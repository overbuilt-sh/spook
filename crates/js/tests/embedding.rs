//! What a host can do with a runtime.

mod common;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::Thread;
use std::time::{Duration, Instant};

use common::{new_vm, run_in, text};
use spook_js::{
    Error, Flags, Hooks, HostClass, HostData, JsResult, Limits, ModuleSource, NoHooks, ObjectId,
    ParsedScript, Place, PropertyKey, Tracer, Value, Vm,
};

#[test]
fn native_functions_see_arguments_and_host_state() {
    let mut vm = new_vm();
    vm.set_host_data(Box::new(Vec::<String>::new()));
    let global = vm.global();
    vm.define_function(global, "log", 1, |vm, call| {
        let line = vm.to_js_string(call.arg(vm, 0))?.to_string();
        vm.host_data::<Vec<String>>().expect("set above").push(line);
        Ok(Value::from(call.len()))
    });
    assert_eq!(run_in(&mut vm, "log('a'); log('b', 'c')"), "2");
    assert_eq!(
        run_in(&mut vm, "log(Symbol())"),
        "throws TypeError: Cannot convert a Symbol value to a string"
    );
    assert_eq!(vm.host_data::<Vec<String>>().unwrap().join(","), "a,b");
}

#[test]
fn scripts_can_be_parsed_in_another_thread() {
    let parse = |text: &str| {
        let text: Arc<str> = text.into();
        std::thread::spawn(move || ParsedScript::new(text)).join().unwrap()
    };
    let script = parse(
        "class Größe { #wert = 'Ω≈ç'; static s = /a+/g; get wert() { return this.#wert + `${[...'né'].length}日本` } }
        function outer(a, { b = 2, ...rest } = {}) { var 変数 = () => a + b + Object.keys(rest).length; return 変数() }
        new Größe().wert + outer(1, { c: 3, d: 4 }) + outer.toString().length",
    );
    let mut vm = new_vm();
    let result = vm.run_parsed_script(script.unwrap(), "test.js", Place::default()).unwrap();
    assert_eq!(text(&mut vm, result), "Ω≈ç2日本5107");
    // What it declares is there for others, also when it is compiled much later.
    assert_eq!(run_in(&mut vm, "outer(5) + new Größe().wert"), "7Ω≈ç2日本");
    assert!(parse("let a; let a").is_none());
    assert!(parse(&"(".repeat(1_000_000)).is_none());
}

#[test]
fn calling_back_into_scripts() {
    let mut vm = new_vm();
    let function = vm.run_script("(function (a, b) { return this.x + a + b })", "test.js").unwrap();
    let this = vm.new_object();
    let key = vm.key("x");
    vm.set(this, key, Value::Number(1.0)).unwrap();
    let result = vm.call(function, this.into(), &[Value::Number(2.0), Value::Number(3.0)]).unwrap();
    assert_eq!(text(&mut vm, result), "6");
}

#[test]
fn constructors_and_accessors() {
    let mut vm = new_vm();
    let prototype = vm.new_object();
    let constructor = vm.new_constructor("Event", 1, prototype, move |vm, call| {
        let object = vm.new_object_with_prototype(Some(prototype));
        let key = vm.key("type");
        vm.define_value(object, key, call.arg(vm, 0), spook_js::Flags::ALL);
        Ok(object.into())
    });
    let handles = [vm.persist(prototype.into()), vm.persist(constructor.into())];
    let get = vm.new_function_from("get upper", 0, |vm, call| {
        let this = vm.to_object(call.this())?;
        let key = vm.key("type");
        let name = vm.get(this, key)?;
        let name = vm.to_js_string(name)?.to_string().to_uppercase();
        Ok(vm.new_string(&name))
    });
    let key = vm.key("upper");
    vm.define_accessor(prototype, key, get.into(), Value::Undefined, spook_js::Flags::CONFIGURABLE);
    let (global, key) = (vm.global(), vm.key("Event"));
    vm.define_value(global, key, constructor.into(), spook_js::Flags::HIDDEN);
    let source = "class Click extends Event {}; const e = new Event('click'); [e.upper, e instanceof Event, e.constructor.name]";
    assert_eq!(run_in(&mut vm, source), "CLICK,true,Event");
    handles.into_iter().for_each(|handle| vm.release(handle));
}

/// Like `element.dataset`: every string property lives in the host.
struct Dataset(RefCell<HashMap<(u64, String), String>>);

impl Dataset {
    fn name(vm: &Vm, object: ObjectId, key: PropertyKey) -> Option<(u64, String)> {
        let id = vm.host_id(object.into())?;
        (!vm.is_symbol(key)).then(|| (id, vm.key_name(key).to_string()))
    }
}

impl HostClass for Dataset {
    fn get(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let Some(name) = Self::name(vm, object, key) else { return Ok(None) };
        Ok(self.0.borrow().get(&name).map(|text| (vm.new_string(text), Flags::ALL)))
    }

    fn set(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey, value: Value) -> JsResult<Option<bool>> {
        let Some(name) = Self::name(vm, object, key) else { return Ok(None) };
        let value = vm.to_js_string(value)?.to_string();
        self.0.borrow_mut().insert(name, value);
        Ok(Some(true))
    }

    fn delete(&self, vm: &mut Vm, object: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        let Some(name) = Self::name(vm, object, key) else { return Ok(None) };
        Ok(self.0.borrow_mut().remove(&name).map(|_| true))
    }

    fn keys(&self, vm: &mut Vm, object: ObjectId) -> JsResult<Vec<PropertyKey>> {
        let id = vm.host_id(object.into());
        let mut names: Vec<_> =
            self.0.borrow().keys().filter(|(i, _)| Some(*i) == id).map(|(_, n)| n.clone()).collect();
        names.sort();
        Ok(names.iter().map(|name| vm.key(name)).collect())
    }
}

#[test]
fn host_objects_intercept_properties() {
    let mut vm = new_vm();
    let class = Rc::new(Dataset(RefCell::default()));
    let global = vm.global();
    for (name, id) in [("one", 1), ("two", 2)] {
        let object = vm.new_host_object(Some(class.clone()), id, None, None);
        let key = vm.key(name);
        vm.set(global, key, object.into()).unwrap();
    }
    let source = "one.b = 1; one.a = 'x'; one[0] = 'i'; two.a = 'y'; delete one.b;
        [one.a + two.a, 'b' in one, one.b === undefined, Object.keys(one), JSON.stringify(one), typeof one.toString, { ...two }.a]";
    assert_eq!(run_in(&mut vm, source), "xy,false,true,0,a,{\"0\":\"i\",\"a\":\"x\"},function,y");
    assert_eq!(class.0.borrow()[&(1, "a".to_owned())], "x");
}

#[test]
fn array_buffers_share_memory_with_the_host() {
    let mut vm = new_vm();
    let bytes = Rc::new(RefCell::new(vec![1, 2, 3]));
    let buffer = vm.new_buffer_over(Rc::clone(&bytes), None, false);
    let (global, key) = (vm.global(), vm.key("memory"));
    vm.set(global, key, buffer.into()).unwrap();
    assert_eq!(run_in(&mut vm, "const view = new Uint8Array(memory); view[0] = 9; view.join()"), "9,2,3");
    bytes.borrow_mut()[2] = 7;
    assert_eq!(run_in(&mut vm, "view.join()"), "9,2,7");
    assert!(run_in(&mut vm, "memory.transfer()").starts_with("throws TypeError"));
}

#[test]
fn errors_nobody_caught_are_reported() {
    let mut vm = new_vm();
    let source = "function fail() { throw new TypeError('bad') }\nPromise.reject(new Error('lost')); Promise.reject(1).catch(() => {});\nfail()";
    let Err(Error::Exception(error)) = vm.run_script(source, "app.js") else { panic!("should throw") };
    let report = vm.describe_exception(error);
    assert!(report.starts_with("TypeError: bad\n    at fail (app.js:1:25)\n    at app.js:3:1"), "{report}");
    vm.run_jobs();
    let lost: Vec<_> =
        vm.take_unhandled_rejections().into_iter().map(|(_, e)| vm.describe_exception(e)).collect();
    assert_eq!(lost.len(), 1);
    assert!(lost[0].starts_with("Error: lost\n    at app.js:2:16"), "{}", lost[0]);
    let Err(Error::Exception(error)) = vm.run_script("let a = 1;\nlet b = ;", "bad.js") else {
        panic!("should throw")
    };
    let report = vm.describe_exception(error);
    assert!(report.starts_with("SyntaxError: Unexpected token ';'\n    at bad.js:2:9"), "{report}");
}

#[test]
fn host_promises() {
    let mut vm = new_vm();
    let promise = vm.new_host_promise();
    let handle = vm.persist(promise.into());
    let (global, key) = (vm.global(), vm.key("loaded"));
    vm.set(global, key, promise.into()).unwrap();
    run_in(&mut vm, "var seen = 'waiting'; loaded.then(v => seen = v); 0");
    assert_eq!(run_in(&mut vm, "seen"), "waiting");
    let value = vm.new_string("done");
    vm.settle_promise(promise, Ok(value));
    vm.run_jobs();
    assert_eq!(run_in(&mut vm, "seen"), "done");
    vm.release(handle);
}

// Modules.

struct Modules(HashMap<&'static str, &'static str>);

impl Hooks for Modules {
    fn resolve_module(&mut self, _: u32, specifier: &str, _referrer: &str) -> Result<String, String> {
        Ok(specifier.trim_start_matches("./").to_owned())
    }

    fn load_module(&mut self, _: u32, address: &str, _kind: Option<&str>) -> ModuleSource {
        match self.0.get(address) {
            Some(&"later") => ModuleSource::Pending,
            Some(text) => ModuleSource::Ready((*text).to_owned()),
            None => ModuleSource::Failed(format!("no {address}")),
        }
    }
}

fn import(modules: &[(&'static str, &'static str)]) -> (Vm, String) {
    let mut vm = Vm::new(Box::new(Modules(modules.iter().copied().collect())), Limits::default());
    let result = vm.import("./main", "").map(Value::from);
    vm.run_jobs();
    let text = match result {
        Ok(promise) if matches!(vm.promise_result(promise.as_object().unwrap()), Some(Ok(_))) => {
            run_in(&mut vm, "globalThis.out")
        }
        Ok(promise) => text(&mut vm, promise),
        Err(error) => format!("{error:?}"),
    };
    (vm, text)
}

#[test]
fn modules_link_and_run() {
    let cases: &[(&[(&str, &str)], &str)] = &[
        (
            &[
                (
                    "main",
                    "import d, { x as y, inc } from './a'; import * as ns from './a'; inc(); globalThis.out = [d, y, ns.x, Object.keys(ns)]",
                ),
                ("a", "export let x = 1; export const inc = () => x++; export default 'd'"),
            ],
            "d,2,2,default,inc,x",
        ),
        (
            &[
                ("main", "import { b } from './b'; export const a = () => 'a'; globalThis.out = b()"),
                ("b", "import { a } from './main'; export function b() { return a() + 'b' }"),
            ],
            "ab",
        ),
        (
            &[
                ("main", "export * from './a'; const { v } = await import('./a'); globalThis.out = v"),
                ("a", "export const v = await Promise.resolve(5)"),
            ],
            "5",
        ),
        (&[("main", "globalThis.out = [import.meta === import.meta, typeof this]")], "true,undefined"),
        (
            &[
                ("main", "import data from './a' with { type: 'json' }; globalThis.out = data.x"),
                ("a", "{\"x\": 3}"),
            ],
            "3",
        ),
        (
            &[("main", "import { nope } from './a'"), ("a", "")],
            "rejects SyntaxError: The module 'a' does not provide an export named 'nope'",
        ),
        (&[("main", "import './missing'")], "rejects TypeError: no missing"),
        (&[("main", "await import('./a')"), ("a", "throw 1")], "rejects 1"),
        // Deferred modules run once something looks at them, except for what they have to wait for.
        (
            &[
                (
                    "main",
                    "import defer * as a from './a'; const { out } = globalThis; out.push('main');
                    a.then; out.push(a.x, a[Symbol.toStringTag])",
                ),
                ("a", "import './b'; globalThis.out.push('a'); export const x = 1"),
                ("b", "globalThis.out = ['b']; await 1"),
            ],
            "b,main,a,1,Deferred Module",
        ),
        (
            &[
                ("main", "const a = await import.defer('./a'); globalThis.out = 1; a.x"),
                ("a", "throw out + 1"),
            ],
            "rejects 2",
        ),
        (
            &[
                ("main", "import source from './a' with { type: 'text' }; globalThis.out = source"),
                ("a", "some text"),
            ],
            "some text",
        ),
        (
            &[("main", "import source a from './a'"), ("a", "")],
            "rejects SyntaxError: The module 'a' has no source object",
        ),
    ];
    for (modules, expected) in cases {
        assert_eq!(import(modules).1, *expected, "{}", modules[0].1);
    }
}

#[test]
fn modules_can_arrive_later() {
    let (mut vm, _) = import(&[("main", "import { x } from './a'; globalThis.out = x"), ("a", "later")]);
    assert_eq!(run_in(&mut vm, "globalThis.out"), "undefined");
    vm.provide_module("a", None, ModuleSource::Ready("export const x = 'arrived'".to_owned()));
    vm.run_jobs();
    assert_eq!(run_in(&mut vm, "globalThis.out"), "arrived");
    let (mut vm, _) = import(&[
        ("main", "globalThis.out = import.meta.url; import './b'; await 1; throw 1"),
        ("b", "later"),
    ]);
    assert!(!vm.has_module_run("main"));
    vm.provide_module(
        "b",
        None,
        ModuleSource::Moved("globalThis.b = import.meta.url".to_owned(), "c".to_owned()),
    );
    vm.run_jobs();
    assert_eq!(run_in(&mut vm, "[globalThis.b, globalThis.out].join()"), "c,main");
    assert!(vm.has_module_run("main") && vm.is_script("x + 1") && !vm.is_script("x +"));
}

/// A host that has everything but the first time that it is asked.
#[derive(Clone, Default)]
struct Shaky(Rc<RefCell<Vec<String>>>);

impl Hooks for Shaky {
    fn resolve_module(&mut self, _: u32, specifier: &str, referrer: &str) -> Result<String, String> {
        self.0.borrow_mut().push(format!("{specifier} from {referrer}"));
        Ok(specifier.to_owned())
    }

    fn load_module(&mut self, _: u32, address: &str, _kind: Option<&str>) -> ModuleSource {
        self.0.borrow_mut().push(address.to_owned());
        if address == "a" {
            return ModuleSource::Ready("import x from 'b'; globalThis.out = x".to_owned());
        }
        match self.0.borrow().iter().filter(|asked| *asked == address).count() {
            1 => ModuleSource::Failed("not now".to_owned()),
            _ => ModuleSource::Value(Value::Number(7.0)),
        }
    }
}

#[test]
fn missing_modules_are_asked_for_again() {
    let host = Shaky::default();
    let mut vm = Vm::new(Box::new(host.clone()), Limits::default());
    let first = vm.load_graph("a").unwrap();
    assert_eq!(first.has_all(), Some(false));
    let second = vm.load_graph("a").unwrap();
    assert_eq!((first.has_all(), second.has_all()), (Some(false), Some(true)));
    // Nothing ran yet, and what is there is not loaded twice.
    assert_eq!(run_in(&mut vm, "globalThis.out"), "undefined");
    vm.run_graph(&second).unwrap();
    vm.run_jobs();
    assert_eq!(run_in(&mut vm, "globalThis.out"), "7");
    assert_eq!(host.0.borrow().join(","), "a,b from a,b,b from a,b");
}

#[test]
fn strings_import_like_the_code_that_runs_them() {
    let host = Shaky::default();
    let mut vm = Vm::new(Box::new(host.clone()), Limits::default());
    let source = "Function(\"import('b')\")(); (0, eval)(\"import('b')\"); eval(\"Function('import(\\\\'b\\\\')')()\")";
    vm.run_script(source, "own.js").unwrap();
    let asked = host.0.borrow().iter().filter(|line| *line == "b from own.js").count();
    assert_eq!(asked, 3, "{:?}", host.0.borrow());
}

// Limits.

struct Deadline(Instant);

impl Hooks for Deadline {
    fn should_interrupt(&mut self) -> bool {
        Instant::now() > self.0
    }
}

#[test]
fn long_loops_are_interrupted() {
    for source in [
        "for (;;) {}",
        "try { for (;;) {} } catch {} finally { for (;;) {} }",
        "/(a+)+$/.test('a'.repeat(40) + 'b')",
        "Array.prototype.indexOf.call({ length: 2 ** 53 - 1 }, 1)",
        "new Array(2 ** 32 - 1).join()",
        "(function f() { Promise.resolve().then(f) })()",
        "[...{ [Symbol.iterator]: () => ({ next: () => ({}) }) }]",
        "9n ** (9n ** 9n)",
    ] {
        let deadline = Instant::now() + Duration::from_millis(30);
        let mut vm =
            Vm::new(Box::new(Deadline(deadline)), Limits { heap_bytes: 256 << 20, ..Limits::default() });
        let result = vm.run_script(source, "test.js");
        vm.run_jobs();
        assert!(deadline.elapsed() < Duration::from_secs(5), "{source} went on: {result:?}");
    }
}

/// Tells a thread that it has to stop, and counts how often it asks.
#[derive(Clone, Default)]
struct Teller {
    is_over: Arc<AtomicBool>,
    asked: Arc<AtomicUsize>,
    blocked: Arc<Mutex<Option<Thread>>>,
}

impl Hooks for Teller {
    fn should_interrupt(&mut self) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed);
        self.is_over.load(Ordering::Acquire)
    }

    fn will_block(&mut self, thread: Option<Thread>) -> bool {
        *self.blocked.lock().unwrap() = thread;
        true
    }
}

#[test]
fn blocked_threads_sleep_until_something_happens() {
    let limits = Limits { can_block: true, ..Limits::default() };
    let wait = |time: &str| format!("Atomics.wait(new Int32Array(new SharedArrayBuffer(8)), 0, 0, {time})");
    let teller = Teller::default();
    let mut vm = Vm::new(Box::new(teller.clone()), limits);
    let start = Instant::now();
    assert_eq!(run_in(&mut vm, &wait("300")), "timed-out");
    assert!(start.elapsed() >= Duration::from_millis(300));
    let asked = teller.asked.load(Ordering::Relaxed);
    assert!(asked < 20, "it asked {asked} times");
    assert!(teller.blocked.lock().unwrap().is_none());

    // The host can stop it at any time.
    let teller = Teller::default();
    let host = teller.clone();
    let stop = std::thread::spawn(move || {
        while host.blocked.lock().unwrap().is_none() {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(100));
        host.is_over.store(true, Ordering::Release);
        host.blocked.lock().unwrap().as_ref().unwrap().unpark();
    });
    let mut vm = Vm::new(Box::new(teller.clone()), limits);
    // It only ends by itself if nobody stops it.
    assert!(matches!(vm.run_script(&wait("20000"), "test.js"), Err(Error::Terminated)));
    stop.join().unwrap();
    let asked = teller.asked.load(Ordering::Relaxed);
    assert!(asked < 20, "it asked {asked} times");

    // Others are asked.
    let deadline = Instant::now() + Duration::from_millis(50);
    let mut vm = Vm::new(Box::new(Deadline(deadline)), limits);
    assert!(matches!(vm.run_script(&wait("20000"), "test.js"), Err(Error::Terminated)));
    assert!(deadline.elapsed() < Duration::from_secs(10));
}

#[test]
fn deep_recursion_is_a_range_error() {
    for source in [
        "(function f() { f() })()",
        "const o = { get x() { return this.x } }; o.x",
        "const o = { toString() { return `${this}` } }; String(o)",
        "let p = {}; for (let i = 0; i < 1e5; i++) p = new Proxy(p, {}); p.x",
        "let a = []; for (let i = 0; i < 1e5; i++) a = [a]; JSON.stringify(a)",
        "let a = []; for (let i = 0; i < 1e5; i++) a = [a]; a.flat(Infinity).length; String(a)",
        "eval('('.repeat(1e5))",
        "eval('['.repeat(1e5) + ']'.repeat(1e5))",
        "new RegExp('('.repeat(1e5) + ')'.repeat(1e5))",
        "JSON.parse('['.repeat(1e5))",
    ] {
        let result = common::run(source);
        assert!(
            result.starts_with("throws RangeError") || result.starts_with("throws SyntaxError"),
            "{source}: {result}"
        );
    }
    // Catching it leaves a working runtime.
    assert_eq!(
        common::run("(function f() { try { f() } catch { return 1 } })(); [1, 2].map(x => x + 1).join()"),
        "2,3"
    );
}

#[test]
fn memory_is_limited() {
    for source in [
        "let s = 'x'; for (;;) s += s",
        "const a = []; for (;;) a.push([a])",
        "const a = []; for (;;) a.push('x'.repeat(1e6) + a.length)",
        "'x'.repeat(2 ** 30)",
        "'abc'.padEnd(2 ** 31)",
        "new Array(2 ** 32 - 1).fill(0)",
        "const a = []; for (let i = 0; ; i += 200) a[i] = 1",
    ] {
        let mut vm = Vm::new(Box::new(NoHooks), Limits { heap_bytes: 32 << 20, ..Limits::default() });
        let result = run_in(&mut vm, source);
        assert!(result == "terminated" || result.starts_with("throws RangeError"), "{source}: {result}");
    }
}

/// A tree of the host's: node 1 is in the document, 2 and 3 are not but belong
/// together. Every node lives as long as something in its tree does.
#[derive(Default)]
struct Forest {
    wrappers: RefCell<HashMap<u64, ObjectId>>,
    traced: RefCell<Vec<u64>>,
}

struct TreeNode {
    id: u64,
    forest: Rc<Forest>,
    listeners: RefCell<Vec<Value>>,
}

impl Forest {
    fn keep_tree(&self, id: u64, tracer: &mut Tracer) {
        let tree: &[u64] = if id == 1 { &[1] } else { &[2, 3] };
        if !self.traced.borrow().contains(&id) {
            self.traced.borrow_mut().extend(tree);
            tree.iter().filter_map(|n| self.wrappers.borrow().get(n).copied()).for_each(|o| tracer.object(o));
        }
    }
}

impl HostData for TreeNode {
    fn trace(&self, tracer: &mut Tracer) {
        self.forest.keep_tree(self.id, tracer);
        self.listeners.borrow().iter().for_each(|l| tracer.value(*l));
    }
}

struct ForestHooks(Rc<Forest>);

impl Hooks for ForestHooks {
    fn trace_roots(&self, tracer: &mut Tracer) {
        self.0.traced.borrow_mut().clear();
        self.0.keep_tree(1, tracer);
    }

    fn collected(&mut self, is_live: &dyn Fn(ObjectId) -> bool) {
        self.0.wrappers.borrow_mut().retain(|_, object| is_live(*object));
    }
}

fn plant(limits: Limits) -> (Rc<Forest>, Vm) {
    let forest = Rc::new(Forest::default());
    let mut vm = Vm::new(Box::new(ForestHooks(forest.clone())), limits);
    let global = vm.global();
    let shared = forest.clone();
    vm.define_function(global, "node", 1, move |vm, call| {
        let id = vm.to_number(call.arg(vm, 0))? as u64;
        if let Some(known) = shared.wrappers.borrow().get(&id).copied() {
            return Ok(vm.keep(known.into()));
        }
        let data = TreeNode { id, forest: shared.clone(), listeners: RefCell::default() };
        let object = vm.new_host_object(None, id, Some(Rc::new(data)), None);
        shared.wrappers.borrow_mut().insert(id, object);
        Ok(object.into())
    });
    vm.define_function(global, "listen", 2, |vm, call| {
        let node = vm.host_object_data::<TreeNode>(call.arg(vm, 0)).expect("a node");
        node.listeners.borrow_mut().push(call.arg(vm, 1));
        Ok(Value::Undefined)
    });
    (forest, vm)
}

/// Most collections only look at what is new.
#[test]
fn new_host_objects_live_as_long_as_their_old_tree() {
    let source = "var two = node(2), lost = 0;\
        for (let i = 0; i < 50; i++) {\
            two = null;\
            for (let j = 0; j < 9; j++) ({});\
            two = node(2);\
            for (let j = 0; j < i % 7; j++) ({});\
            node(3).mark = i;\
            for (let j = 0; j < 9; j++) ({});\
            if (node(3).mark !== i) lost++;\
        }\
        lost";
    for stress_gc in 1..12 {
        let (_, mut vm) = plant(Limits { stress_gc, ..Limits::default() });
        assert_eq!(run_in(&mut vm, source), "0", "{stress_gc}");
    }
}

/// Holds a value, and says so when it gets another.
struct Holder {
    value: Cell<Value>,
    reports: bool,
    traced: Rc<Cell<usize>>,
}

impl HostData for Holder {
    fn trace(&self, tracer: &mut Tracer) {
        self.traced.set(self.traced.get() + 1);
        tracer.value(self.value.get());
    }

    fn reports_values(&self) -> bool {
        self.reports
    }
}

struct HolderHooks(Rc<RefCell<Vec<Value>>>);

impl Hooks for HolderHooks {
    fn trace_roots(&self, tracer: &mut Tracer) {
        self.0.borrow().iter().for_each(|value| tracer.value(*value));
    }

    fn collected(&mut self, _: &dyn Fn(ObjectId) -> bool) {
        self.0.borrow_mut().clear();
    }
}

/// A runtime with `hold(object, value)`, `held(object)` and `holder()`.
fn holders(limits: Limits, reports: bool) -> (Rc<Cell<usize>>, Vm) {
    let (traced, new) = (Rc::new(Cell::new(0)), Rc::new(RefCell::new(Vec::new())));
    let mut vm = Vm::new(Box::new(HolderHooks(new.clone())), limits);
    let global = vm.global();
    let count = traced.clone();
    vm.define_function(global, "holder", 0, move |vm, _| {
        let data = Holder { value: Cell::new(Value::Null), reports, traced: count.clone() };
        Ok(vm.new_host_object(None, 0, Some(Rc::new(data)), None).into())
    });
    vm.define_function(global, "hold", 2, move |vm, call| {
        let holder = vm.host_object_data::<Holder>(call.arg(vm, 0)).expect("a holder");
        holder.value.set(call.arg(vm, 1));
        if reports {
            new.borrow_mut().push(call.arg(vm, 1));
        }
        Ok(Value::Undefined)
    });
    vm.define_function(global, "held", 1, |vm, call| {
        let holder = vm.host_object_data::<Holder>(call.arg(vm, 0)).expect("a holder");
        Ok(vm.keep(holder.value.get()))
    });
    (traced, vm)
}

#[test]
fn values_that_the_host_reports_live_in_old_objects() {
    let source = "const all = Array.from({ length: 9 }, holder); let lost = 0;\
        for (let i = 0; i < 60; i++) {\
            hold(all[i % 9], { i, inner: [i] });\
            for (let j = 0; j < i % 11; j++) ({});\
            const { i: at, inner } = held(all[i % 9]);\
            if (at !== i || inner[0] !== i) lost++;\
            if (i > 8 && held(all[(i + 1) % 9]).inner[0] !== i - 8) lost++;\
        }\
        lost";
    for reports in [true, false] {
        for stress_gc in 1..12 {
            let (_, mut vm) = holders(Limits { stress_gc, ..Limits::default() }, reports);
            assert_eq!(run_in(&mut vm, source), "0", "{stress_gc} {reports}");
        }
    }
}

#[test]
fn old_objects_that_report_are_left_alone() {
    let count = |reports| {
        let (traced, mut vm) = holders(Limits::default(), reports);
        run_in(&mut vm, "var all = Array.from({ length: 1000 }, holder); 0");
        vm.collect_garbage();
        traced.set(0);
        run_in(&mut vm, "for (let i = 0; i < 300; i++) 'x'.repeat(1e5); 0");
        traced.get()
    };
    assert_eq!(count(true), 0);
    assert!(count(false) >= 1000);
}

#[test]
fn host_objects_live_as_long_as_their_tree() {
    let (forest, mut vm) = plant(Limits::default());
    let live = |vm: &mut Vm| {
        vm.collect_garbage();
        let mut ids: Vec<_> = forest.wrappers.borrow().keys().copied().collect();
        ids.sort_unstable();
        ids
    };
    // Expandos survive on a node nothing but the document refers to, and on one
    // that is only reachable through another part of its tree.
    run_in(&mut vm, "node(1).mark = 'one'; node(3).mark = 'three'; var two = node(2); node(2) === two");
    assert_eq!(live(&mut vm), [1, 2, 3]);
    assert_eq!(run_in(&mut vm, "[node(1).mark, node(3).mark]"), "one,three");
    // A listener that refers back to its node does not keep it.
    run_in(&mut vm, "{ const n = node(3); listen(n, () => n) }");
    assert_eq!(live(&mut vm), [1, 2, 3]);
    run_in(&mut vm, "two = null");
    assert_eq!(live(&mut vm), [1]);
    assert_eq!(run_in(&mut vm, "[node(1).mark, node(3).mark]"), "one,");
}

/// Stands for the object with the id that it finds in its cell.
struct Proxy(Rc<Cell<Option<ObjectId>>>);

impl HostClass for Proxy {
    fn stands_for(&self, _: &mut Vm, _: ObjectId) -> Option<ObjectId> {
        self.0.get()
    }

    fn get(&self, vm: &mut Vm, _: ObjectId, _: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        vm.throw_type("closed")
    }
}

#[test]
fn proxies_of_the_host_stand_for_others() {
    let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
    let target = Rc::new(Cell::new(None));
    let proxy = vm.new_host_object(Some(Rc::new(Proxy(target.clone()))), 0, None, None);
    let (global, key) = (vm.global(), vm.key("proxy"));
    vm.set(global, key, proxy.into()).unwrap();
    target.set(Some(vm.new_object()));
    let source = "Object.defineProperty(proxy, 'me', { get() { return this === proxy }, enumerable: true });\
        proxy.a = 1;\
        [proxy.me, proxy.a, 'a' in proxy, Object.keys(proxy), delete proxy.a, proxy.a, Reflect.setPrototypeOf(proxy, null),\
        Reflect.preventExtensions(proxy)] + ''";
    assert_eq!(run_in(&mut vm, source), "true,1,true,me,a,true,,false,false");
    target.set(None);
    assert_eq!(run_in(&mut vm, "try { proxy.a } catch (e) { e.message }"), "closed");
}

/// Has two items by index, and counts what it is asked for.
struct Counted(Rc<Cell<u32>>);

impl Counted {
    fn count<T>(&self, answer: T) -> JsResult<T> {
        self.0.set(self.0.get() + 1);
        Ok(answer)
    }
}

impl HostClass for Counted {
    fn only_indexes(&self) -> bool {
        true
    }

    fn stands_for(&self, _: &mut Vm, _: ObjectId) -> Option<ObjectId> {
        self.0.set(self.0.get() + 1);
        None
    }

    fn get(&self, _: &mut Vm, _: ObjectId, key: PropertyKey) -> JsResult<Option<(Value, Flags)>> {
        let PropertyKey::Index(index) = key else { return self.count(None) };
        self.count((index < 2).then(|| (f64::from(index).into(), Flags::ENUMERABLE)))
    }

    fn set(&self, _: &mut Vm, _: ObjectId, key: PropertyKey, _: Value) -> JsResult<Option<bool>> {
        self.count(matches!(key, PropertyKey::Index(_)).then_some(false))
    }

    fn delete(&self, _: &mut Vm, _: ObjectId, key: PropertyKey) -> JsResult<Option<bool>> {
        self.count(matches!(key, PropertyKey::Index(_)).then_some(false))
    }
}

#[test]
fn only_indexes_of_a_global_object_ask_the_host() {
    let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
    let count = Rc::new(Cell::new(0));
    let install = |vm: &mut Vm| {
        vm.set_global_class(Rc::new(Counted(count.clone())));
        let (global, prototype) = (vm.global(), vm.new_object());
        vm.set_prototype(global, Some(prototype));
    };
    install(&mut vm);
    let realm = vm.create_realm();
    vm.in_realm(realm, install);
    let names = "var x = 0; function f() { return x } let y = 0; globalThis.window = globalThis;
        Object.defineProperty(window, 'z', { get() { return x }, set(value) { x = value }, configurable: true });
        for (let i = 0; i < 50; i++) {
            x = x + 1; window.x = window.x + 1; globalThis.x += 1; y += f() && 1; z = z + 1; window.z = window.z + 1;
            window['x'] = window['x'] + 1; implicit = i; window['made' + i] = i; typeof missing; window.missing; 'x' in window;
            f(); window.f(); Reflect.set(window, 'x', x); Reflect.getOwnPropertyDescriptor(window, 'x');
            delete window['made' + i]; window[-1] = i; window['01'] = i
        }
        [x, window.x, y, z, implicit, window[-1], window['01'], typeof made1].join()";
    let indexes = "[window[0], window[1], window[2], Reflect.set(window, 0, 5), window[0]].join()";
    let check = |vm: &mut Vm| {
        count.set(0);
        assert_eq!(run_in(vm, names), "300,300,50,300,49,49,49,undefined");
        assert_eq!(count.get(), 0);
        assert_eq!(run_in(vm, indexes), "0,1,,false,0");
        assert!(count.get() >= 5);
    };
    check(&mut vm);
    vm.in_realm(realm, check);
}

struct Marked(Rc<Cell<u32>>);

impl HostData for Marked {
    fn trace(&self, _: &mut Tracer) {
        self.0.set(self.0.get() + 1);
    }
}

#[test]
fn released_realms_go_with_their_functions() {
    let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
    let realm = vm.create_realm();
    let traced = Rc::new(Cell::new(0));
    vm.in_realm(realm, |vm| vm.set_realm_data(Rc::new(Marked(traced.clone()))));
    let f = vm.in_realm(realm, |vm| vm.run_script("var x = 1; () => ++x + [].concat(2)", "")).unwrap();
    let (global, key) = (vm.global(), vm.key("f"));
    vm.set(global, key, f).unwrap();
    vm.release_realm(realm);
    vm.collect_garbage();
    assert_eq!((run_in(&mut vm, "f()").as_str(), traced.get()), ("22", 1));
    run_in(&mut vm, "f = null");
    vm.collect_garbage();
    assert_eq!(traced.get(), 1);
    assert_eq!(vm.create_realm(), realm);
    assert_eq!(vm.in_realm(realm, |vm| run_in(vm, "typeof x + [1, 2].map(x => x * 2)")), "undefined2,4");
}

#[test]
fn threads_share_memory() {
    let limits = Limits { can_block: true, ..Limits::default() };
    let mut vm = Vm::new(Box::new(NoHooks), limits);
    let buffer = vm.run_script("var sab = new SharedArrayBuffer(8), view = new Int32Array(sab); sab", "test");
    let memory = vm.shared_memory(buffer.expect("runs")).expect("is shared");
    let other = std::thread::spawn(move || {
        let mut vm = Vm::new(Box::new(NoHooks), limits);
        let buffer = vm.new_shared_array_buffer(memory);
        let (global, name) = (vm.global(), vm.key("sab"));
        vm.define_value(global, name, buffer.into(), Flags::ALL);
        let source = "const view = new Int32Array(sab); Atomics.store(view, 1, 1); Atomics.wait(view, 0, 0)";
        let result = vm.run_script(source, "other").expect("runs");
        vm.to_js_string(result).expect("is a string").to_string()
    });
    // Goes on until the other thread waits.
    let source = "while (!Atomics.load(view, 1) || !Atomics.notify(view, 0)); 'woken'";
    assert!(vm.run_script(source, "test").is_ok());
    assert_eq!(other.join().expect("does not panic"), "ok");
}

#[test]
fn async_waits_end() {
    let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
    let source = "var log = [], view = new Int32Array(new SharedArrayBuffer(8));
        for (const [at, time] of [[0, 1], [1, Infinity]])
            Atomics.waitAsync(view, at, 0, time).value.then(v => log.push(at + v));
        // The first is out of time by then, but that is for a later task.
        for (const start = Date.now(); Date.now() < start + 5;);
        Atomics.notify(view, 1)";
    vm.run_script(source, "test").expect("runs");
    let end = vm.next_timeout().expect("one has a timeout");
    std::thread::sleep(end.saturating_duration_since(std::time::Instant::now()));
    vm.settle_waiters();
    assert!(vm.run_jobs().is_empty());
    assert!(!vm.has_waiters());
    let log = vm.run_script("log.join()", "test").expect("runs");
    assert_eq!(vm.to_js_string(log).expect("is a string").to_string(), "1ok,0timed-out");
}

#[test]
fn exported_classes_have_decorators() {
    let modules = [
        (
            "a",
            "const d = c => { c.n = 1 }; @d export class A {} export @d class B {} @d class C {} export { C }",
        ),
        ("b", "const d = c => { c.n = 1 }; export default @d class {}"),
        ("c", "const d = c => { c.n = 1 }; @d export default class C {}"),
        ("d", "const d = c => { c.n = 1 }; @d export @d class C {}"),
        ("e", "@d export const x = 1"),
    ];
    let mut vm = Vm::new(Box::new(Modules(HashMap::from(modules))), Limits::default());
    let source = "var log = [];
        import('a').then(({ A, B, C }) => log.push(A.n + B.n + C.n)).then(() => import('b')).then(m => log.push(m.default.n, m.default.name))
        .then(() => import('c')).then(m => log.push(m.default.n)).then(() => import('d')).catch(e => log.push(e.name))
        .then(() => import('e')).catch(e => log.push(e.name))";
    assert!(vm.run_script(source, "test").is_ok());
    assert!(vm.run_jobs().is_empty());
    assert_eq!(run_in(&mut vm, "log.join()"), "3,1,default,1,SyntaxError,SyntaxError");
}
