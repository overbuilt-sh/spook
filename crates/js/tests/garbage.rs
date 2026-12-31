//! Collecting at every opportunity finds values that nothing keeps alive.

mod common;

use common::text;
use spook_js::{Limits, NoHooks, Vm};

#[test]
fn everything_in_use_survives() {
    let sources = [
        "class A { #p = { v: [1] }; get v() { return this.#p.v } } const list = []; for (let i = 0; i < 40; i++) list.push(new A()); list.every(a => a.v[0] === 1)",
        "let s = ''; for (let i = 0; i < 200; i++) s += String(i) + { a: i }.a; s.length === 980",
        "function* g() { for (let i = 0; i < 30; i++) yield { i } } [...g()].map(o => [o]).flat().every((o, i) => o.i === i)",
        "(async () => { let n = 0; for (let i = 0; i < 30; i++) n += (await Promise.all([{ i }, Promise.resolve([i])]))[1][0]; return n === 435 })()",
        "const m = new Map(); for (let i = 0; i < 50; i++) m.set({ i }, [i]); [...m].every(([k, v]) => k.i === v[0])",
        "JSON.stringify(JSON.parse('[{\"a\":[1,2,{\"b\":\"c\"}]}]', (k, v) => v)) === '[{\"a\":[1,2,{\"b\":\"c\"}]}]'",
        "[5, 3, 1].sort((a, b) => ({ d: a - b }).d).join('') === '135'",
        "'a1b2'.replace(/\\d/g, d => `<${[d]}>`) === 'a<1>b<2>'",
        "const p = new Proxy({}, { get: (t, k) => ({ k }) }); let ok = true; for (let i = 0; i < 30; i++) ok &&= p['x' + i].k === 'x' + i; ok",
        // New values of an old object, both when adding and when replacing properties.
        "const o = {}; for (let i = 0; i < 100; i++) o['k' + (i % 50)] = { i }; let ok = true; for (let i = 0; i < 50; i++) ok &&= o['k' + i].i === i + 50; ok",
        "const w = new WeakMap(); let k = {}; const first = k; for (let i = 0; i < 30; i++) { const next = {}; w.set(k, next); k = next } let n = 0; for (let at = first; at = w.get(at);) n++; n === 30",
        // Objects built the same way after all earlier ones were collected.
        "function make(i) { return { a: i, b: { c: i } } } let ok = true; for (let i = 0; i < 100; i++) ok &&= String(make(i)) === '[object Object]' && make(i).b.c === i; ok",
    ];
    for source in sources {
        for stress_gc in [1, 3] {
            let mut vm = Vm::new(Box::new(NoHooks), Limits { stress_gc, ..Limits::default() });
            assert_eq!(common::run_in(&mut vm, source), "true", "{source}");
        }
    }
}

#[test]
fn garbage_is_freed() {
    let limits = Limits { heap_bytes: 64 << 20, ..Limits::default() };
    let mut vm = Vm::new(Box::new(NoHooks), limits);
    // Far more than the limit in total, in objects that refer to each other.
    let source =
        "for (let i = 0; i < 2000; i++) { const a = { text: 'x'.repeat(1e5) + i }; a.self = [a] } 'done'";
    assert_eq!(common::run_in(&mut vm, source), "done");
}

#[test]
fn weak_references_are_cleared() {
    let mut vm = common::new_vm();
    let source = "var log = []; var ref = new WeakRef({}); var registry = new FinalizationRegistry(v => log.push(v)); registry.register({}, 'gone'); 0";
    common::run_in(&mut vm, source);
    vm.collect_garbage();
    vm.run_jobs();
    assert_eq!(common::run_in(&mut vm, "[ref.deref() === undefined, log]"), "true,gone");
}

/// A weak reference shows when everything was looked at.
#[test]
fn garbage_alone_rarely_makes_everything_be_looked_at() {
    let mut vm = common::new_vm();
    common::run_in(&mut vm, "var ref = new WeakRef({}); var make = n => { while (n--) 'x'.repeat(1e5) }; 0");
    assert_eq!(common::run_in(&mut vm, "make(1700); 0"), "0");
    assert_eq!(common::run_in(&mut vm, "ref.deref() === undefined"), "false");
    // But not never.
    assert_eq!(common::run_in(&mut vm, "make(3500); 0"), "0");
    assert_eq!(common::run_in(&mut vm, "ref.deref() === undefined"), "true");
}

#[test]
fn persistent_handles_keep_values() {
    let mut vm = common::new_vm();
    let value = vm.run_script("({ toString: () => 'kept' })", "test.js").unwrap();
    let handle = vm.persist(value);
    vm.collect_garbage();
    let value = vm.persistent_value(&handle);
    assert_eq!(text(&mut vm, value), "kept");
    vm.release(handle);
}

#[test]
fn functions_run_after_their_syntax_trees_are_gone() {
    let mut vm = common::new_vm();
    let source = r"
        const outer = 1, tag = (parts, ...values) => parts.raw.join('|') + values;
        var all = {
            plain(a, b = a + outer, ...rest) { let sum = a + b; for (const r of rest) sum += r; return sum },
            arrow: async => async * 2,
            nested: x => y => z => x + y + z + outer,
            named: function fact(n) { return n < 2 ? 1 : n * fact(n - 1) },
            * generator() { yield* [1, 2]; return 3 },
            get getter() { return this.arrow(4) },
            ['comp' + 'uted']({ a: { b }, ...others }, [c, , d = 5]) { return [b, others.e, c, d].join() },
            template: v => tag`a${v}\n${() => v}`.replace(/\s/g, ''),
            sloppy: function (a) { arguments[0] = 9; return a + eval('var q = 1; a + q') + q },
            strict: function () { 'use strict'; return this === undefined },
            inits: () => { for (var f = () => ('x' in { x: 1 }) + 'in', i = 0; i < 1; i++); return f() },
            regexp: s => /(?<n>[a-c/]+)/u.exec(s).groups.n,
            async later(v) { return (await v) + outer },
            pick: (f = a => a * 2, g = function () { return 5 }) => () => f(g()),
            * keys() { return class { [yield 1] = () => 4; static { this.first = 6 } static { this.second = 7 } } },
        };
        class Base { constructor(v) { this.v = v } who() { return 'base' + this.v } }
        class Sub extends Base {
            #secret = 7; static made = 0; field = () => this.#secret;
            constructor(...args) { const make = () => super(...args); make(); Sub.made++ }
            who() { return (() => super.who())() + this.#hidden() + (#secret in this) }
            #hidden() { return this.field() }
            static { this.late = () => new this(3).who() }
        }
        class Plain extends Base {}
        const more = () => old => old + 1;
        class Decorated { @more f = 1; @more g = (() => 2)(); h = 3 }
        const change = (value, context) => { context.addInitializer(function () { this.changed = true }) };
        @change class Changed { a = 1; b = () => this.a }
        var log = [];
        0";
    assert_eq!(common::run_in(&mut vm, source), "0");
    // The first collection leaves what is new.
    vm.collect_garbage();
    vm.collect_garbage();
    let calls = [
        ("all.plain(1, undefined, 3, 4)", "10"),
        ("all.arrow(4)", "8"),
        ("all.nested(1)(2)(3)", "7"),
        ("all.named(5) + all.named.name", "120fact"),
        ("[...all.generator()].join()", "1,2"),
        ("all.getter", "8"),
        ("all.computed({ a: { b: 1 }, e: 2 }, [3, 4])", "1,2,3,5"),
        ("all.template(1)", "a|\\n|1,()=>v"),
        ("all.sloppy(1)", "20"),
        ("(0, all.strict)()", "true"),
        ("all.inits()", "truein"),
        ("all.regexp('xab/cx')", "ab/c"),
        ("Sub.late() + Sub.made", "base37true1"),
        ("all.pick()()", "10"),
        (
            "var keys = all.keys(); keys.next(); var Late = keys.next('k').value; Late.first + Late.second",
            "13",
        ),
        ("new Late().k()", "4"),
        ("new Plain(8).who()", "base8"),
        ("var d = new Decorated(); [d.f, d.g, d.h].join()", "2,3,3"),
        ("new Changed().b() + '' + Changed.changed", "1true"),
        ("Plain.toString() + Changed.toString().slice(0, 13)", "class Plain extends Base {}@change class"),
        ("all.plain.toString().slice(0, 22)", "plain(a, b = a + outer"),
        ("all.later(1).then(v => log.push(v)); 0", "0"),
    ];
    for (call, expected) in calls {
        assert_eq!(common::run_in(&mut vm, call), expected, "{call}");
        vm.collect_garbage();
        vm.collect_garbage();
    }
    vm.run_jobs();
    assert_eq!(common::run_in(&mut vm, "log.join()"), "2");
}

#[test]
fn syntax_trees_go_at_once_when_nothing_happens() {
    let mut vm = common::new_vm();
    let many: String =
        (0..2000).map(|i| format!("function f{i}(a) {{ return [a, a + {i}, {{ a }}] }}\n")).collect();
    let calls: String = (0..1000).map(|i| format!("f{i}({i});")).collect();
    common::run_in(&mut vm, &format!("{many}{calls} 0"));
    vm.collect_garbage();
    let before = vm.memory();
    common::run_in(&mut vm, &(1000..1500).map(|i| format!("f{i}({i});")).collect::<String>());
    vm.collect_at_rest();
    assert!(vm.memory() < before * 3 / 4, "{} of {before} bytes are left", vm.memory());
    assert_eq!(common::run_in(&mut vm, "f1999(1).slice(0, 2).join()"), "1,2000");
}
