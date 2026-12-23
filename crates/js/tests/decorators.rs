//! Decorators, and `accessor` fields.

mod common;

use common::check;

/// A decorator that logs its name, the kind and name of what it gets, and returns something.
const LOG: &str = "var log = [];
    function dec(id, result) {
        log.push('eval ' + id);
        return function (value, context) {
            log.push(`${id} ${context.kind} ${String(context.name)} ${typeof value}`);
            context.addInitializer?.(function () { log.push('init ' + id + ' ' + typeof this) });
            return result;
        };
    }
";

fn check_logged(cases: &[(&str, &str)]) {
    let sources: Vec<String> = cases.iter().map(|(source, _)| format!("{LOG}{source}")).collect();
    let cases: Vec<(&str, &str)> =
        sources.iter().zip(cases).map(|(source, (_, expected))| (source.as_str(), *expected)).collect();
    check(&cases);
}

#[test]
fn decorators_run_in_order() {
    check_logged(&[
        (
            "@dec('a') @dec('b') class C { @dec('f') x = 1; @dec('m') [(log.push('key'), 'm')]() {} @dec('s') static s() {} }
            log.join()",
            "eval a,eval b,eval f,eval m,key,eval s,s method s function,m method m function,\
             f field x undefined,b class C function,a class C function,init s function,init b function,init a function",
        ),
        (
            "class C { @dec('f') x = log.push('value'); @dec('m') m() {} y = log.push('y') }
            log = []; new C; log.join()",
            "init m object,value,init f object,y",
        ),
        (
            "class C { @dec('1') static x = log.push('x'); @dec('2') static m() {} static { log.push('block') } }
            log.slice(4).join()",
            "init 2 function,x,init 1 function,block",
        ),
    ]);
}

#[test]
fn decorators_replace() {
    check(&[
        (
            "const twice = f => function (x) { return f.call(this, x) * 2 }; new class { @twice m(x) { return x + 1 } }().m(2)",
            "6",
        ),
        (
            "const one = () => () => 1; const o = new class { @one get a() { return 0 } @one static get b() {} }; o.a + ',' + o.constructor.b",
            "1,1",
        ),
        (
            "const d = (n, l) => () => v => (l?.push(n), v * 10 + n); const l = []; new class { @(d(1, l)) @(d(2, l)) x = 3 }().x + ' ' + l",
            "312 1,2",
        ),
        (
            "const d = () => ({ get() { return 'got' }, init: v => v + 1 }); const o = new class { @d accessor x = 1; }; o.x",
            "got",
        ),
        (
            "const d = ({ get, set }) => ({ set(v) { set.call(this, v * 2) }, init: v => v + 1 }); const o = new class { @d accessor #x = 1; m(v) { const old = this.#x; this.#x = v; return old + ',' + this.#x } }; o.m(4)",
            "2,8",
        ),
        (
            "const d = () => function () { return 'new' }; new class { @d #m() {} m() { return this.#m() } }().m()",
            "new",
        ),
        (
            "const d = () => () => 'new'; class C { @d static #m() {} static m() { return C.#m() } } C.m()",
            "new",
        ),
        (
            "const d = c => class extends c { static y = 2 }; @d class C { static x = this === C; static z = C.y } C.x + ',' + C.z",
            "true,2",
        ),
        (
            "const d = c => class D extends c { static #x() {} }; @d class C { static #m() { return 1 } static m() { return C.#m() } } C.m() + C.name",
            "1D",
        ),
        (
            "const d = c => class extends c {}; class P { static p = 'p' } @d class C extends P { static p = 'c'; static q = super.p } C.q",
            "p",
        ),
        // The last one of two with the same name stays.
        ("const d = () => () => 1; new class { @d m() {} m() { return 2 } }().m()", "2"),
        (
            "const d = () => 1; class C { @d m() {} }",
            "throws TypeError: A decorator must return a function or undefined",
        ),
        (
            "const d = () => 1; class C { @d accessor m }",
            "throws TypeError: An accessor decorator must return an object or undefined",
        ),
        ("@(() => 1) class C {}", "throws TypeError: A class decorator must return a function or undefined"),
    ]);
}

#[test]
fn decorators_get_a_context() {
    check(&[
        (
            "let c; const d = (_, x) => { c = x }; class C { @d static #x = 5 } Object.keys(c) + ' ' + c.name + c.private + c.static",
            "kind,access,static,private,name,addInitializer #xtruetrue",
        ),
        (
            "let c; const d = (_, x) => { c = x }; class C { @d x = 5 } const o = new C; c.access.set(o, 6); [Object.keys(c.access), c.access.get(o), c.access.has(o), c.access.has({})].join()",
            "has,get,set,6,true,false",
        ),
        (
            "let c; const d = (_, x) => { c = x }; class C { @d #x = 5; static other = class { #x } } const o = new C; c.access.set(o, 6); [c.access.get(o), c.access.has(o), c.access.has({})].join()",
            "6,true,false",
        ),
        (
            "let c; const d = (_, x) => { c = x }; class C { @d 1() {} } typeof c.name + Object.keys(c.access)",
            "stringhas,get",
        ),
        (
            "let c; const d = (_, x) => { c = x }; const C = @d class {}; Object.keys(c) + c.name",
            "kind,name,addInitializerC",
        ),
        (
            "let c; const d = (_, x) => { c = x }; class C { @d x } c.addInitializer(() => {})",
            "throws TypeError: addInitializer can only be called while the decorator runs",
        ),
        ("let f; const d = value => { f = value.name }; class C { @d get x() {} } f", "get x"),
        ("const ns = { n: 1, d() { r = this.n } }; let r; class C { @ns.d x } r", "1"),
        ("let r; class A { static #d(v) { r = this === A } static { class B { @A.#d x } } } r", "true"),
    ]);
}

#[test]
fn decorator_syntax() {
    check(&[
        ("const d = () => {}; @d class C { }; C.toString()", "@d class C { }"),
        ("class C { @d constructor() {} }", "throws SyntaxError: Constructors cannot have decorators"),
        ("class C { @d static {} }", "throws SyntaxError: Unexpected token '{'"),
        ("@d function f() {}", "throws SyntaxError: Unexpected token 'function'"),
        ("if (1) @d class C {}", "throws SyntaxError: Unexpected token '@'"),
        (
            "const d = () => {}; class C { @d ['a']() { return 1 } @d static = 2 } const o = new C; o.a() + o.static",
            "3",
        ),
        ("const d = c => c; (@d class { static x = 1 }).x", "1"),
        (
            "function* g() { @(yield 1) class C { @(yield 2) x } return C.name } const i = g(); i.next(); i.next(() => {}); i.next(() => {}).value",
            "C",
        ),
        (
            "class C { accessor x = 1; accessor\n y = 2; static accessor z = 3 } const o = new C; [o.x, 'accessor' in o, o.y, C.z, Object.keys(o)].join()",
            "1,true,2,3,accessor,y",
        ),
        (
            "class C { accessor #x = 1; has(o) { return #x in o } get() { return this.#x } } const o = new C; o.has(o) + ',' + o.get()",
            "true,1",
        ),
    ]);
}
