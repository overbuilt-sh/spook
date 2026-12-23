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
