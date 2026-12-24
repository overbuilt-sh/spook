//! Syntax and semantics of the language itself.

mod common;
use common::check;

#[test]
fn scopes_and_hoisting() {
    check(&[
        ("typeof f + typeof v; var v = 1; function f() {}", "functionundefined"),
        ("{ let a = 1 } typeof a", "undefined"),
        ("a; let a", "throws ReferenceError: Cannot access 'a' before initialization"),
        ("const c = 1; c = 2", "throws TypeError: Assignment to constant variable."),
        ("let fs = []; for (let i = 0; i < 3; i++) fs.push(() => i); fs.map(f => f())", "0,1,2"),
        ("(function () { return typeof this })()", "object"),
        ("(function () { 'use strict'; return typeof this })()", "undefined"),
        ("undeclared = 1; delete globalThis.undeclared", "true"),
        ("'use strict'; undeclared = 1", "throws ReferenceError: undeclared is not defined"),
        ("{ function inner() { return 1 } } inner()", "1"),
        ("let x = 1; { eval('var y = x + 1'); } y", "2"),
        ("function f(a, b = () => a) { var a = 2; return [a, b()] } f(1)", "2,1"),
    ]);
}

#[test]
fn functions_and_arguments() {
    check(&[
        ("function f(a) { arguments[0] = 2; return a } f(1)", "2"),
        ("function f(a) { 'use strict'; arguments[0] = 2; return a } f(1)", "1"),
        ("((a, b = a + 1, ...rest) => [a, b, rest.length])(1, undefined, 3, 4)", "1,2,2"),
        ("(function (a, b = 1, c) {}).length", "1"),
        ("const f = () => {}; f.name", "f"),
        ("new (function () { this.x = new.target === undefined })().x", "false"),
        ("(() => {}).prototype === undefined", "true"),
        ("new (() => {})", "throws TypeError: function is not a constructor"),
        ("Math.max(...[1, 5, 3], ...new Set([9]))", "9"),
        ("function f() { return this.v } f.bind({ v: 7 })()", "7"),
        ("String(function  f ( a ) { })", "function  f ( a ) { }"),
    ]);
}

#[test]
fn operators() {
    check(&[
        ("[7 % -3, -7 % 3, 2 ** 10, 7 / 2 | 0, -1 >>> 28, 1 << 33]", "1,-1,1024,3,15,2"),
        ("[1 + '2', '3' * '4', [] + {}, +[], +'0x1f', -'']", "12,12,[object Object],0,31,0"),
        ("[null == 0, null >= 0, undefined == null, NaN != NaN, '1' == 1]", "false,true,true,true,true"),
        ("let n = null; [n?.a.b.c, n ?? 1, 0 ?? 1, (n ||= 2), (n &&= 3)]", ",1,0,2,3"),
        ("typeof null + typeof 1n + typeof Symbol() + typeof undeclared", "objectbigintsymbolundefined"),
        ("10n ** 20n + 1n", "100000000000000000001"),
        ("1n + 1", "throws TypeError: Cannot mix BigInt and other types, use explicit conversions"),
        ("[2n > 1, 1n == 1, -7n / 2n, -7n % 2n, 5n & 3n, -1n >> 3n]", "true,true,-3,-1,1,-1"),
        ("0.1 + 0.2", "0.30000000000000004"),
        ("let i = 0; const o = { get a() { i++; return 1 } }; o.a += 1; i", "1"),
        ("void 0 ?? 'x' in { x: 1 }", "true"),
    ]);
}

#[test]
fn control_flow() {
    check(&[
        (
            "let s = ''; outer: for (const a of 'ab') for (const b of 'xy') { if (b == 'y') continue outer; s += a + b } s",
            "axbx",
        ),
        ("let s = ''; for (const k in { b: 1, 2: 1, a: 1, 1: 1 }) s += k; s", "12ba"),
        ("(() => { try { return 1 } finally { return 2 } })()", "2"),
        ("let s = ''; for (;;) { try { break } finally { s += 'f' } } s", "f"),
        ("switch (3) { case 1: 'a'; default: 'd'; case 2: 'b' }", "b"),
        ("try { throw 1 } catch { 'caught' }", "caught"),
        ("try { null.x } catch (e) { e.message }", "Cannot read properties of null (reading 'x')"),
        ("do { var x = 1; continue } while (false); x", "1"),
        ("with ({ a: 5 }) a", "5"),
    ]);
}

#[test]
fn iterator_protocol_closes() {
    check(&[(
        "let log = [];
         const it = { [Symbol.iterator]() { return this }, next() { return { value: 1, done: false } }, return() { log.push('closed'); return {} } };
         for (const x of it) break;
         const [a] = it;
         try { for (const x of it) throw 1 } catch {}
         log.length",
        "3",
    )]);
}

#[test]
fn destructuring_and_templates() {
    check(&[
        (
            "const { a = 1, b: { c }, ...rest } = { b: { c: 2 }, d: 3, e: 4 }; [a, c, Object.keys(rest)]",
            "1,2,d,e",
        ),
        ("let a = 1, b = 2; [a, b] = [b, a]; [a, b]", "2,1"),
        ("const [x, , y = 3, ...z] = [1, 2, undefined, 4, 5]; [x, y, z]", "1,3,4,5"),
        ("const { x } = null", "throws TypeError: Cannot destructure 'null' as it is null."),
        ("`a${1 + 1}b${`c${3}`}`", "a2bc3"),
        ("((s, ...v) => s.raw.join('|') + v)`a\\n${1}b`", "a\\n|b1"),
        ("const f = s => s; const g = () => f`x`; g() === g()", "true"),
    ]);
}

#[test]
fn classes() {
    check(&[
        (
            "class A { #x = 1; get x() { return this.#x } static s = 2; static #p() { return 3 } static q() { return this.#p() } } [new A().x, A.s, A.q()]",
            "1,2,3",
        ),
        (
            "class A { constructor(v) { this.v = v } m() { return 'A' + this.v } } class B extends A { m() { return 'B' + super.m() } } new B(1).m()",
            "BA1",
        ),
        (
            "class A extends Array {} const a = new A(1, 2, 3); [a.length, a.map(x => x) instanceof A]",
            "3,true",
        ),
        (
            "class A extends Object { constructor() { this.x } } new A",
            "throws ReferenceError: Must call super constructor in derived class before accessing 'this' or returning from derived constructor",
        ),
        ("class A {} A()", "throws TypeError: Class constructor A cannot be invoked without 'new'"),
        ("class A { static #x; static has(o) { return #x in o } } [A.has(A), A.has({})]", "true,false"),
        (
            "let log = ''; class A { static { log += 'b' } [(log += 'k', 'm')]() {} static f = log += 'f' } log",
            "kbf",
        ),
        (
            "class E extends TypeError {} const e = new E('x'); [e instanceof TypeError, String(e), Object.prototype.toString.call(e)]",
            "true,TypeError: x,[object Error]",
        ),
    ]);
}

#[test]
fn generators() {
    check(&[
        (
            "function* g() { const x = yield 1; yield x * 2 } const i = g(); [i.next().value, i.next(5).value, i.next().done]",
            "1,10,true",
        ),
        (
            "function* g(of) { return yield of(1) } const i = g(x => x + 1); [i.next().value, i.next(5).value]",
            "2,5",
        ),
        ("async function f(of) { return await of(1) } f(x => x + 1)", "2"),
        (
            "function* a() { yield 1; return 2 } function* b() { yield* [0]; yield yield* a() } [...b()]",
            "0,1,2",
        ),
        (
            "let s = ''; function* g() { try { yield 1 } finally { s += 'f' } } for (const x of g()) break; s",
            "f",
        ),
        ("function* g() { yield 1 } const i = g(); i.return(7).value + String(i.next().done)", "7true"),
    ]);
}

#[test]
fn async_functions_and_job_order() {
    check(&[
        (
            "(async () => { const a = await 1; try { await Promise.reject(2) } catch (e) { return a + e } })()",
            "3",
        ),
        (
            "const log = [];
             const all = (async () => { log.push(1); await null; log.push(4) })();
             Promise.resolve().then(() => log.push(5));
             log.push(2);
             all.then(() => log.push(6)); log.push(3);
             all.then(() => {}).then(() => log)",
            "1,2,3,4,5,6",
        ),
        (
            "(async () => { let s = 0; for await (const x of [1, Promise.resolve(2)]) s += x; return s })()",
            "3",
        ),
        (
            "async function* g() { yield 1; yield 2 } (async () => { const r = []; for await (const x of g()) r.push(x); return r })()",
            "1,2",
        ),
        ("(async () => { null.x })()", "rejects TypeError: Cannot read properties of null (reading 'x')"),
    ]);
}

#[test]
fn explicit_resource_management() {
    check(&[(
        "const log = []; { using a = { [Symbol.dispose]() { log.push('a') } }; using b = { [Symbol.dispose]() { log.push('b') } }; log.push('body') } log",
        "body,b,a",
    )]);
}

#[test]
fn early_errors_and_odd_syntax() {
    for source in [
        "let a; let a",
        "let a; var a",
        "'use strict'; with (a) {}",
        "'use strict'; 010",
        "return",
        "break",
        "({ a: 1 } = 1)",
        "a?.b = 1",
        "for (let x of a, b);",
        "class A { #a; #a }",
        "this.#x",
        "new.target",
        "function f(a, a) { 'use strict' }",
        "/(/",
        "`${",
        "async () => { await = 1 }",
        "1++",
        "x: x: 1",
        "import 'a'",
        "if (1) class C {}",
        "({ get a(b) {} })",
        "\"\\u{110000}\"",
        "a ?? b || c",
        "-1 ** 2",
    ] {
        assert!(common::run(source).starts_with("throws SyntaxError"), "{source}");
    }
    check(&[
        ("var let_ = 1\nvar yield = 2, async = 3, of = 4, get = 5; yield + async + of + get", "14"),
        ("let i = 1\ni\n++\ni", "2"),
        ("(() => { return\n1 })()", "undefined"),
        ("1 <!-- 2\n", "1"),
        ("var a = 6, g = 1, i = 2; a /2/ g", "3"),
        ("[1_000, 0b11, 0o17, .5e1, 010, 08.5]", "1000,3,15,5,8,8.5"),
        ("'\\x41\\u{1F600}\\101\\\n'", "A😀A"),
        ("var \\u0061b = 1; ab", "1"),
        ("async\n() => 1", "throws SyntaxError: Unexpected token '=>'"),
    ]);
}

#[test]
fn old_scripts_look_at_the_stack() {
    check(&[
        ("function f() { return f.caller } function g() { return f() } g().name", "g"),
        ("function f() { return f.caller } (() => { 'use strict'; return f() })()", "null"),
        ("function f() { return f.caller } f()", "null"),
        ("function f() { return f.arguments.length } f(1, 2)", "2"),
        ("function f() {} f.arguments", "null"),
        (
            "(function () { 'use strict' }).caller",
            "throws TypeError: 'caller', 'callee', and 'arguments' properties may not be accessed",
        ),
    ]);
}

#[test]
fn tail_calls_of_strict_code_use_no_stack() {
    check(&[
        ("'use strict'; function f(n) { return n ? f(n - 1) : 'done' } f(1e5)", "done"),
        (
            "'use strict'; function f(n) { return n > 0 && (0, g(...[n - 1])) } const g = f.bind(null); f(1e5)",
            "false",
        ),
        (
            "'use strict'; function f(n) { try { return g() } catch { return n } } function g() { throw 1 } f(3)",
            "3",
        ),
        ("'use strict'; function f() { return g() } function g() { return 5 } new f() instanceof f", "true"),
        (
            "function f(n) { return n ? f(n - 1) : 'done' } f(1e5)",
            "throws RangeError: Maximum call stack size exceeded",
        ),
    ]);
}

#[test]
fn large_switches_find_the_first_equal_case() {
    let source = r"
        var log = [], see = v => (log.push(v), v), two = 2, big = 'x'.repeat(100);
        const dense = v => { switch (v) {
            case 1: return 'one'; case 2: return 'two'; case 0: return 'zero'; case -1: return 'minus';
            case 1: return 'never'; case (5): return 'five'; case '1': return 'text';
            default: return 'other' } };
        const sparse = v => { switch (v) {
            case 1e9: return 'a'; case 0.5: return 'b'; case 0: return 'c'; case -7e5: return 'd';
            case 1e300: return 'e'; case 4294967296: return 'f' } return 'none' };
        const text = v => { switch (v) {
            case 'a': case '': return 1; case 'b' : return 2; case 'cd': return 3; case '\u{1F600}': return 4; case 'e': return 5 } };
        // Falls through, also into and out of the default, and evaluates only what it has to.
        const mixed = v => { let out = ''; switch (v) {
            case 1: out += 1; case 2: out += 2; break; default: out += 'd'; case 3: out += 3; case 4: out += 4; break;
            case see(5): out += 5; case 6: out += 6; case see(v): out += 'v' } return out };
        const nested = v => { for (const k of [v, v + 1]) { switch (k) {
            case 1: continue; case 2: { let k = 'in'; try { return k } finally { log.push(v) } }
            case 3: break; case 4: return () => k; case 5: return 0 } log.push(k) } return 'end' };
        const all = [
            [1, 2, -0, -1, 5, '1', '2', 3, 1.5, NaN, null, undefined, 1n, {}, 2 ** 32 + 1, Infinity].map(dense),
            [1e9, .5, -0, -7e5, 1e300, 4294967296, 1, NaN, '0'].map(sparse),
            ['a', '', 'b', 'c' + 'd', '\u{1F600}', 'e', 'f', big, 1, null].map(text),
            [1, 2, 3, 4, 5, 6, 7].map(mixed), [log.splice(0)],
            [nested(1), nested(2), nested(3)(), nested(5), nested(6)], [log],
        ];
        all.map(list => list.join()).join(' ')";
    let expected = "one,two,zero,minus,five,text,other,other,other,other,other,other,other,other,other,other \
         a,b,c,d,e,f,none,none,none 1,1,2,3,4,5,,,, 12,2,34,4,56v,6v,v 5,5,5,7 in,in,4,0,end 1,2,3,6,7";
    check(&[(source, expected)]);
}

#[test]
fn errors_in_functions_end_the_loops_around() {
    for source in ["for (;;) (function () { ) })", "while (1) x => { ) }", "do ({ m() { ) } }); while (1)"] {
        assert!(common::run(source).starts_with("throws SyntaxError"), "{source}");
    }
}
