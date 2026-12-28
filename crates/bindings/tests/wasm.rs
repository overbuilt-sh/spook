//! `WebAssembly`, and collecting garbage across the two engines.

mod common;
use common::{Page, STRESS};

fn encode(source: &str) -> Vec<u8> {
    let buffer = wast::parser::ParseBuffer::new(source).unwrap();
    wast::parser::parse::<wast::Wat>(&buffer).unwrap().encode().unwrap()
}

/// An expression for the bytes of a module.
fn bytes(source: &str) -> String {
    format!("new Uint8Array({:?})", encode(source))
}

fn page() -> Page {
    let mut page = Page::new("<!doctype html><title>t</title>", &[]);
    let log = page.run(
        "const make = (bytes, imports, options) =>
            new WebAssembly.Instance(new WebAssembly.Module(bytes, options), imports).exports;
        const failure = f => { try { f(); return 'none' } catch (e) { return `${e.name}: ${e.message}` } };",
    );
    assert_eq!(log, "");
    page
}

fn check(page: &mut Page, cases: &[(&str, &str)]) {
    for (expression, expected) in cases {
        assert_eq!(page.eval(expression), *expected, "{expression}");
    }
}

fn define(page: &mut Page, name: &str, source: &str) {
    assert_eq!(page.run(&format!("var {name} = {};", bytes(source))), "");
}

const VALUES: &str = r#"(module
    (import "a" "f" (func $f (param i32 i64 f32 f64 externref) (result i64 f64)))
    (import "a" "g" (global $g (mut i32)))
    (memory (export "m") 1 3)
    (table (export "t") 2 10 funcref)
    (func (export "add") (param i32 i32) (result i32) (i32.add (local.get 0) (local.get 1)))
    (func (export "call") (param i32 i64 f32 f64 externref) (result i64 f64)
        (global.set $g (i32.add (global.get $g) (i32.const 1)))
        (call $f (local.get 0) (local.get 1) (local.get 2) (local.get 3) (local.get 4)))
    (func (export "grow") (result i32) (memory.grow (i32.const 1)))
    (func (export "trap") unreachable)
    (func $deep (export "deep") (call $deep))
    (func (export "same") (param externref) (result externref) (local.get 0))
    (func $caught (param i32) (result i32) (local.get 0))
    (elem (i32.const 0) $caught))"#;

#[test]
fn values_pass_in_both_directions() {
    let mut page = page();
    define(&mut page, "values", VALUES);
    page.run(
        "var seen, g = new WebAssembly.Global({ value: 'i32', mutable: true }, 5);
        var x = make(values, { a: { g, f(...a) { seen = a; return [a[1] + 1n, a[3] * 2] } } });",
    );
    check(
        &mut page,
        &[
            ("x.add(2 ** 31 - 1, '1')", "-2147483648"),
            ("x.call(-1, 2n ** 63n, 0.1, 1.5, seen).join()", "-9223372036854775807,3"),
            ("seen.map(String).join()", "-1,-9223372036854775808,0.10000000149011612,1.5,undefined"),
            ("g.value", "6"),
            ("failure(() => x.call(1, 1))", "TypeError: Cannot convert value to a BigInt"),
            ("[null, undefined, -0, 7, 2 ** 40, 'a', seen].every(v => Object.is(x.same(v), v))", "true"),
            ("x.add.name + x.add.length + (x.t.get(0) === x.t.get(0)) + x.t.get(1)", "12truenull"),
            ("x.t.get(0) instanceof Function && x.t.get(0)(8)", "8"),
            ("(x.t.set(1, x.add), x.t.get(1) === x.add)", "true"),
            ("failure(() => x.t.set(1, () => 1)).split(':')[0]", "TypeError"),
            ("failure(() => x.trap())", "RuntimeError: unreachable"),
            ("failure(() => x.deep())", "RangeError: Maximum call stack size exceeded"),
            ("failure(() => new x.add).split(':')[0]", "TypeError"),
            ("Object.isFrozen(x) + String(Object.getPrototypeOf(x))", "truenull"),
        ],
    );
}

#[test]
fn growing_detaches_buffers() {
    let mut page = page();
    define(&mut page, "values", VALUES);
    page.run("var x = make(values, { a: { g: new WebAssembly.Global({ value: 'i32', mutable: true }), f() {} } });");
    check(
        &mut page,
        &[
            ("(b = x.m.buffer, b === x.m.buffer && b.byteLength)", "65536"),
            ("(new Uint8Array(b)[3] = 9, x.grow() + ' ' + b.byteLength + ' ' + b.detached)", "1 0 true"),
            ("x.m.buffer.byteLength + new Uint8Array(x.m.buffer)[3]", "131081"),
            ("(b = x.m.buffer, x.m.grow(0) + ' ' + b.detached)", "2 true"),
            ("failure(() => x.m.grow(2)).split(':')[0]", "RangeError"),
            ("failure(() => structuredClone(x.m.buffer, { transfer: [x.m.buffer] })) !== 'none'", "true"),
            (
                "(b = x.m.toResizableBuffer(), x.m.grow(1), [b.resizable, b.byteLength, b === x.m.buffer].join())",
                "true,196608,true",
            ),
            (
                "(s = new WebAssembly.Memory({ initial: 1, maximum: 2, shared: true }), b = s.buffer, s.grow(1), \
              [b.byteLength, s.buffer.byteLength, Object.isFrozen(b), b[Symbol.toStringTag]].join())",
                "65536,131072,true,SharedArrayBuffer",
            ),
        ],
    );
}

const THROWS: &str = r#"(module
    (import "a" "js" (tag $js (param externref)))
    (import "a" "f" (func $f))
    (tag $own (export "own") (param i32 i64))
    (func (export "throw") (throw $own (i32.const 3) (i64.const 4)))
    (func (export "pass") (call $f))
    (func (export "catch") (result externref)
        (block $h (result externref)
            (try_table (catch $js $h) (call $f))
            (ref.null extern))))"#;

#[test]
fn exceptions_cross() {
    let mut page = page();
    define(&mut page, "throwing", THROWS);
    page.run("var f, y = make(throwing, { a: { js: WebAssembly.JSTag, f: () => f() } }), e;");
    check(
        &mut page,
        &[
            ("failure(() => y.throw()).length > 0", "true"),
            (
                "(() => { try { y.throw() } catch (x) { e = x } return e.is(y.own) + ' ' + e.getArg(y.own, 1) })()",
                "true 4",
            ),
            ("e instanceof WebAssembly.Exception && !(e instanceof Error) && e.stack === undefined", "true"),
            ("(f = () => { throw e }, (() => { try { y.pass() } catch (x) { return x === e } })())", "true"),
            ("(f = () => { throw f }, y.catch() === f)", "true"),
            ("(() => { try { y.pass() } catch (x) { return x === f } })()", "true"),
            ("(f = () => { throw null }, y.catch())", "null"),
            (
                "(f = () => y.throw(), (() => { try { y.catch() } catch (x) { return x.getArg(y.own, 0) } })())",
                "3",
            ),
        ],
    );
}

const STRINGS: &str = r#"(module
    (import "wasm:js-string" "concat" (func $concat (param externref externref) (result (ref extern))))
    (import "wasm:js-string" "length" (func $length (param externref) (result i32)))
    (import "s" "hello " (global $hello (ref extern)))
    (func (export "greet") (param externref) (result externref i32)
        (local $s externref)
        (local.set $s (call $concat (global.get $hello) (local.get 0)))
        (local.get $s) (call $length (local.get $s))))"#;

#[test]
fn modules_use_strings() {
    let mut page = page();
    define(&mut page, "strings", STRINGS);
    page.run("var options = { builtins: ['js-string'], importedStringConstants: 's' };");
    check(
        &mut page,
        &[
            ("make(strings, {}, options).greet('w\u{f6}rld').join()", "hello w\u{f6}rld,11"),
            ("failure(() => make(strings, {}, options).greet(1)).split(':')[0]", "RuntimeError"),
            ("WebAssembly.Module.imports(new WebAssembly.Module(strings, options)).length", "0"),
            ("WebAssembly.Module.imports(new WebAssembly.Module(strings)).length", "3"),
            ("WebAssembly.validate(strings, { builtins: ['js-string', 'js-string'] })", "false"),
        ],
    );
}

#[test]
fn builtin_names_are_converted_before_the_iterator_resumes() {
    let mut page = page();
    define(&mut page, "strings", STRINGS);
    let log = page.run(
        "function* names() {
            let name = 'js-string';
            yield { toString() { return name } };
            name = 'unknown';
        }
        const options = { builtins: names(), importedStringConstants: 's' };
        console.log(make(strings, {}, options).greet('world').join());",
    );
    assert_eq!(log.trim(), "hello world,11");
}

#[test]
fn signature_types_are_converted_one_at_a_time() {
    let mut page = page();
    let log = page.run(
        "function* types() {
            let name = 'i32';
            const item = { toString() { return name } };
            yield item;
            name = 'f64';
            yield item;
        }
        console.log(new WebAssembly.Tag({ parameters: types() }).type().parameters.join());
        const f = new WebAssembly.Function({ parameters: types(), results: types() }, (...args) => args);
        console.log(f(3.5, 4.5).join());
        function* bad() {
            try {
                yield { toString() { throw new RangeError('stop') } };
                console.log('advanced');
            } finally { console.log('closed') }
        }
        console.log(failure(() => new WebAssembly.Tag({ parameters: bad() })));",
    );
    assert_eq!(log.lines().collect::<Vec<_>>(), ["i32,f64", "3,4.5", "RangeError: stop"]);
}

#[test]
fn promises_settle() {
    let mut page = page();
    define(&mut page, "values", VALUES);
    let log = page.run(
        "const log = name => [v => console.log(name, v), e => console.log(name, e.name)];
        WebAssembly.compile(values).then(m => m instanceof WebAssembly.Module).then(...log(1));
        WebAssembly.compile(values.slice(0, 20)).then(...log(2));
        WebAssembly.instantiate(values).then(...log(3));
        WebAssembly.instantiate(values, { a: { f: 1 } }).then(...log(4));
        const response = (type, init) => new Response(values, { headers: { 'content-type': type }, ...init });
        WebAssembly.compileStreaming(response('Application/wasm')).then(m => WebAssembly.Module.exports(m).length).then(...log(5));
        WebAssembly.compileStreaming(response('text/plain')).then(...log(6));
        WebAssembly.instantiateStreaming(Promise.resolve(response('application/wasm')), {
            a: { f() {}, g: new WebAssembly.Global({ value: 'i32', mutable: true }) }
        }).then(r => r.instance.exports.add(1, 2)).then(...log(7));",
    );
    let mut lines: Vec<&str> = log.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        ["1 true", "2 CompileError", "3 TypeError", "4 LinkError", "5 8", "6 TypeError", "7 3"]
    );
}

const OBJECTS: &str = r#"(module
    (type $list (struct (field (mut (ref null $list))) (field (mut externref))))
    (import "a" "f" (func $f (param externref) (result externref)))
    (global $all (mut (ref null $list)) (ref.null $list))
    (table (export "t") 1 externref)
    (func (export "push") (param externref) (result (ref $list))
        (global.set $all (struct.new $list (global.get $all) (call $f (local.get 0))))
        (ref.as_non_null (global.get $all)))
    (func (export "value") (param (ref $list)) (result externref) (struct.get $list 1 (local.get 0)))
    (func (export "next") (param (ref $list)) (result (ref null $list)) (struct.get $list 0 (local.get 0)))
    (func (export "clear") (global.set $all (ref.null $list)))
    (func (export "waste") (local $i i32)
        (loop $l
            (drop (struct.new $list (ref.null $list) (ref.null extern)))
            (local.set $i (i32.add (local.get $i) (i32.const 1)))
            (br_if $l (i32.lt_u (local.get $i) (i32.const 100))))))"#;

const SHARING: &str = "
    let log = [];
    const x = make(objects, { a: { f: v => { log.push(v.n); return { ...v, own: [v.n] } } } });
    for (let n = 0; n < 5; n++) { const node = x.push({ n }); x.waste(); if (x.push({ n: -n }) === node) log.push('same') }
    for (let node = x.push({ n: 9 }); node; node = x.next(node)) log.push(x.value(node).own[0]);
    x.t.set(0, x);
    x.t.grow(3, [1]);
    log.push(x.t.get(2)[0], x.t.length, x.t.get(0) === x);
    x.clear();
    console.log(log.join());";

#[test]
fn collecting_at_any_time_changes_nothing() {
    let run = || {
        let mut page = page();
        define(&mut page, "objects", OBJECTS);
        define(&mut page, "throwing", THROWS);
        page.run(&format!("{{ {SHARING} }}"))
            + &page.run(
                "{ const y = make(throwing, { a: { js: WebAssembly.JSTag, f: () => { throw { a: [1] } } } });
                try { y.throw() } catch (e) { console.log(e.getArg(y.own, 1)) }
                console.log(y.catch().a[0]) }",
            )
    };
    let expected = run();
    assert!(expected.ends_with(",1,4,true4n\n1"), "{expected}");
    for stress in [1, 7] {
        STRESS.set(stress);
        assert_eq!(run(), expected);
    }
    STRESS.set(0);
}

#[test]
fn cycles_between_the_engines_are_garbage() {
    let mut page = page();
    define(&mut page, "objects", OBJECTS);
    let log = page.run(
        "var kept = make(objects, { a: { f: v => v } }), left = 0;
        var gone = new FinalizationRegistry(() => left--);
        const cycle = () => {
            const x = make(objects, { a: { f: v => [v, x] } });
            const node = x.push({});
            x.t.set(0, { x, node, t: x.t });
            left++; gone.register(node, 1);
            left++; gone.register(x, 1);
            left++; gone.register(x.push, 1);
        };
        for (let i = 0; i < 20; i++) cycle();
        const loose = {}; kept.push(loose);",
    );
    assert_eq!(log, "");
    page.vm.collect_garbage();
    // Runs the callbacks.
    page.run("");
    // Something may still be on a stack.
    let left: u32 = page.eval("left").parse().unwrap();
    assert!(left <= 3, "{left}");
    assert_eq!(page.eval("typeof kept.value(kept.next(kept.push(1)))"), "object");
}

#[test]
fn a_closed_page_leaves_nothing() {
    let mut page = page();
    define(&mut page, "objects", OBJECTS);
    assert!(!page.run(&format!("{{ {SHARING} }}")).is_empty());
    let world = std::rc::Rc::downgrade(&page.world);
    drop(page);
    assert_eq!(world.strong_count(), 0);
}

/// Counts with a global of its own, and with one of a script.
const COUNTER: &str = r#"(module
    (import "./main.js" "note" (func $note (param i32)))
    (import "./main.js" "start" (global $start i32))
    (import "./main.js" "nothing" (global $nothing externref))
    (global $count (export "count") (mut i32) (i32.const 5))
    (global $all (export "all") (mut externref) (global.get $nothing))
    (memory (export "memory") 1)
    (func (export "add") (param i32 externref)
        (global.set $count (i32.add (global.get $count) (local.get 0)))
        (global.set $all (local.get 1))
        (call $note (global.get $start))))"#;

const MAIN: &str = "
    import { count, all, add, memory } from './counter.wasm';
    import source counter from './counter.wasm';
    export function note(value) { seen.push(value, count) }
    globalThis.seen = [];
    globalThis.run = async () => {
        for (let i = 0; i < 3; i++) add(2, { i });
        seen.push(all.i, memory instanceof WebAssembly.Memory);
        const again = await import.source('./counter.wasm');
        seen.push(again === counter, counter instanceof WebAssembly.Module);
        seen.push(await import.source('./start.js').catch(e => e.name));
        console.log(seen.join());
    };";

#[test]
fn modules_import_each_other() {
    let text = |source| String::from_utf8(encode(source)).unwrap();
    // The script comes last in this circle, so what it exports is not there yet.
    let early = text(r#"(module (import "./late.js" "value" (global i32)))"#);
    let counter = text(COUNTER);
    let resources = [
        ("counter.wasm", counter.as_str()),
        ("early.wasm", &early),
        ("late.js", "import './early.wasm'; export const value = 1;"),
        ("start.js", "export const start = 7; import './main.js';"),
        ("main.js", MAIN),
    ];
    for stress in [0, 1, 7] {
        STRESS.set(stress);
        let mut page = Page::new("<!doctype html>", &resources);
        let error = page.run("import('https://example.org/dir/late.js').catch(e => console.log(e.name))");
        assert_eq!(error, "LinkError");
        // `start` is missing from the script.
        assert_eq!(
            page.run("import('https://example.org/dir/counter.wasm').catch(e => console.log(e.name))"),
            "SyntaxError"
        );
    }
    let main = format!("export {{ start, nothing }} from './start.js'; {MAIN}");
    let resources = [
        ("counter.wasm", counter.as_str()),
        ("start.js", "export const start = 7, nothing = null;"),
        ("main.js", main.as_str()),
    ];
    for stress in [0, 1, 7] {
        STRESS.set(stress);
        let mut page = Page::new("<!doctype html>", &resources);
        assert_eq!(
            page.run("import('https://example.org/dir/main.js').then(() => run())"),
            "7,7,7,9,7,11,2,true,true,true,SyntaxError"
        );
    }
    STRESS.set(0);
}

/// Adds what it waits for to a field of an object only it knows.
const SUM: &str = r#"(module
    (type $box (struct (field (mut i32))))
    (import "m" "next" (func $next (param i32) (result i32)))
    (import "m" "tag" (tag $tag (param externref)))
    (func $add (param $sum (ref $box)) (param $i i32)
        (struct.set $box 0 (local.get $sum)
            (i32.add (struct.get $box 0 (local.get $sum)) (call $next (local.get $i)))))
    (func (export "sum") (param $n i32) (result i32 externref)
        (local $sum (ref $box))
        (local.set $sum (struct.new $box (i32.const 0)))
        (block $caught (result externref)
            (try_table (catch $tag $caught)
                (loop $again
                    (call $add (local.get $sum) (local.get $n))
                    (br_if $again (local.tee $n (i32.sub (local.get $n) (i32.const 1))))))
            (ref.null extern))
        (local.set 2 (struct.new $box (struct.get $box 0 (local.get $sum))))
        (drop (local.tee $e))
        (struct.get $box 0 (local.get $sum))
        (local.get $e)))"#;

#[test]
fn code_waits_for_promises() {
    let source = SUM.replace("(local $sum (ref $box))", "(local $sum (ref $box)) (local $e externref)");
    let source = source.replace("(local.set 2 (struct.new $box (struct.get $box 0 (local.get $sum))))", "");
    for stress in [0, 1, 7] {
        STRESS.set(stress);
        let mut page = Page::new("<!doctype html>", &[]);
        let script = format!(
            "const pause = () => new Promise(done => setTimeout(done));
            const next = new WebAssembly.Suspending(async i => {{
                await pause();
                if (i == 100) throw {{ i }};
                return i;
            }});
            const module = new WebAssembly.Module({});
            const make = () => new WebAssembly.Instance(module, {{ m: {{ next, tag: WebAssembly.JSTag }} }});
            const sum = WebAssembly.promising(make().exports.sum);
            (async () => {{
                // They take turns.
                const all = await Promise.all([sum(3), sum(10), sum(101), sum(1)]);
                // Without a promise to return, waiting is an error, which the code catches.
                const [, error] = make().exports.sum(1);
                console.log(all.map(([n, e]) => n + (e ? '!' + e.i : '')).join(), error.name);
                // Nothing goes on with this one.
                WebAssembly.promising(make().exports.sum)(1);
            }})();",
            bytes(&source)
        );
        assert_eq!(page.run(&script), "6,55,101!100,1 SuspendError");
    }
    STRESS.set(0);
}
