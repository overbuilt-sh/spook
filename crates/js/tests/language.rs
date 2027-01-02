//! Syntax and semantics of the language itself.

mod common;
use common::check;

#[test]
fn computed_reads_follow_property_changes() {
    check(&[
        ("let o = {x:1,y:2}; ['x','y','x'].map(k => o[k])", "1,2,1"),
        ("let k = Symbol(), o = {[k]:3}; let a = o[k]; o[k]++; [a,o[k]]", "3,4"),
        ("let p = {}, o = Object.create(p), k = 'x'; let a = o[k]; p.x = 3; [a,o[k]]", ",3"),
        ("let p = {x:1}, o = Object.create(p), k = 'x'; let a = o[k]; o.x = 2; [a,o[k]]", "1,2"),
        ("let o = {x:1}, k = 'x'; let a = o[k]; delete o.x; [a,o[k]]", "1,"),
        ("let o = {n:0,get x(){return ++this.n}}, k = 'x'; [o[k],o[k]]", "1,2"),
        ("let o = {x:4,f(){return this.x}}, k = 'f'; [o[k](),o[k]()]", "4,4"),
        ("let n=0, k={toString(){n++; return 'x'}}, o={x:2}; [o[k],o[k],n]", "2,2,2"),
        (
            "let n = 'length', a = [1,2], f = function (x) {}, k = 'x'; let r = [a[n], f[n], a[k], f[k]]; a.push(3); f.x = 1; Array.prototype.x = 2; r.push(a[n], a[k], f[k]); delete Array.prototype.x; r.concat([a[k], 'ab'[n], new Date(5)[k]]).join()",
            "2,1,,,3,2,1,,2,",
        ),
        (
            "function f() { return [f[a], f[c], arguments.length] } var a = 'arguments', c = 'caller'; const [x, y] = f(7); [x[0], y, f[a], f[c]].join()",
            "7,,,",
        ),
        ("let n=0, p=new Proxy({}, {get(){return ++n}}), o=Object.create(p), k='x'; [o[k],o[k]]", "1,2"),
    ]);
}

#[test]
fn arguments_without_an_object() {
    check(&[
        (
            "function f(a) { let s = arguments.length; for (let i = 0; i < arguments.length; i++) s += arguments[i]; return s } [f(), f(1), f(1, 2, 3)].join()",
            "0,2,9",
        ),
        (
            "function f(a) { return [arguments[0], arguments[1], arguments['0'], arguments[-0], arguments[1.5], arguments['length'], a].join() } f(5)",
            "5,,5,5,,1,5",
        ),
        (
            "function f() { return arguments['callee'] === f && arguments[Symbol.iterator] === [].values } f()",
            "true",
        ),
        (
            "function f() { 'use strict'; return arguments['callee'] } f()",
            "throws TypeError: 'caller', 'callee', and 'arguments' properties may not be accessed",
        ),
        // Parameters and elements are the same variables.
        ("function f(a) { a = 2; return arguments[0] } f(1)", "2"),
        ("function f(a) { a++; return arguments[0] } f(1)", "2"),
        ("function f(a) { (() => { [a] = [7] })(); return arguments[0] } f(1)", "7"),
        ("function f(a) { (a) = 3; return arguments[0] } f(1)", "3"),
        ("function f(a) { for (a in { k: 1 }); return arguments[0] } f(1)", "k"),
        ("function f(a) { function a() {} return typeof arguments[0] } f(1)", "function"),
        ("function f(a) { eval('a = 4'); return arguments[0] } f(1)", "4"),
        ("function f(a) { var a = 5; return arguments[0] } f(1)", "5"),
        ("function f(a) { 'use strict'; a = 2; return arguments[0] } f(1)", "1"),
        ("function f(a, b = 1) { a = 2; return arguments[0] + arguments.length } f(1)", "2"),
        ("function f(a) { arguments[0] = 9; return a } f(1)", "9"),
        ("function f(a) { arguments[0]++; return [a, arguments[0]].join() } f(1)", "2,2"),
        ("function f(a) { [arguments[0]] = [6]; return a } f(1)", "6"),
        (
            "function f(a) { delete arguments[0]; return [arguments[0], arguments.length, a].join() } f(1)",
            ",1,1",
        ),
        ("function f(a) { arguments.length = 0; return arguments.length } f(1)", "0"),
        // What is called gets the object.
        (
            "function f() { return arguments[0]() } f(function () { return this.length + ',' + this[1] }, 'x')",
            "2,x",
        ),
        ("function f() { return arguments[0]`x` } f(function () { return this.length })", "1"),
        ("function f() { return new arguments[0]().x } f(function () { this.x = 3 })", "3"),
        (
            "function f() { return arguments[0].g(arguments.length) } f({ x: 1, g(n) { return this.x + n } })",
            "2",
        ),
        ("function f() { return arguments?.[0] + arguments?.length } f(1)", "2"),
        // Other variables of that name.
        ("function f(arguments) { return arguments.length } f('four')", "4"),
        ("function f() { var arguments = [1, 2]; return arguments.length } f()", "2"),
        ("function f() { var arguments; return arguments.length } f(1, 2, 3)", "3"),
        (
            "function f() { { let arguments = 'ab'; if (arguments.length !== 2) return } return arguments.length } f(1)",
            "1",
        ),
        ("function f() { function arguments() {} return arguments.length } f(1)", "0"),
        ("function f() { with ({ arguments: 'abc' }) return arguments.length } f()", "3"),
        // Arrow functions have those of the function around them.
        ("function f() { return (() => arguments.length + arguments[0])() + arguments.length } f(1, 2)", "5"),
        (
            "function f() { return arguments.length + g(); function g() { return arguments.length } } f(1, 2)",
            "2",
        ),
        ("function f(a = arguments.length) { return a } f(undefined, 1)", "2"),
        ("function* g() { yield arguments.length; yield arguments[1] } [...g(1, 2)].join()", "2,2"),
        (
            "class A { constructor() { this.n = arguments.length } } class B extends A { constructor() { super(arguments[0], 1); this.m = arguments.length } } const b = new B(1); [b.n, b.m].join()",
            "2,1",
        ),
        ("function f() { return f.arguments[0] + arguments.length } f(1)", "2"),
        // Somebody gave all objects an element.
        (
            "Object.prototype[1] = 'all'; function f() { return arguments[1] } const s = f(0); delete Object.prototype[1]; s + f(0)",
            "allundefined",
        ),
        (
            "const seen = new Set(); Object.defineProperty(Object.prototype, 1, { configurable: true, get() { seen.add(this); this.length = 7; return 0 } }); function f() { arguments[1]; arguments[1]; return arguments.length } const n = f(0); delete Object.prototype[1]; [n, seen.size === 1].join()",
            "7,true",
        ),
    ]);
}

#[test]
fn joined_strings() {
    check(&[
        (
            "let s = ''; for (let i = 0; i < 100; i++) s += 'part' + i % 10; [s.length, s.slice(0, 10), s.slice(-5), s.charAt(250)].join()",
            "500,part0part1,part9,p",
        ),
        ("let s = 'ab'.repeat(20); s = s + 'é' + s; [s.length, s.charCodeAt(40), s[41]].join()", "81,233,a"),
        (
            "let s = 'ab'.repeat(20); s = s + '\\u{1F600}' + s; [s.length, s.codePointAt(40), s[42], s.at(-1)].join()",
            "82,128512,a,b",
        ),
        (
            "let s = 'x'.repeat(30), l = s + s, r = s + 'y'; const o = { [l + r]: 1 }; [o[s + s + s + 'y'], (l + r).length, l.length].join()",
            "1,91,60",
        ),
    ]);
}

#[test]
fn own_properties_and_loops_over_them() {
    check(&[
        (
            "const o = { a: 1, 2: 1 }, has = k => o.hasOwnProperty(k); [has('a'), has('b'), has(2), has('2'), has('toString'), has(Symbol.iterator)].join()",
            "true,false,true,true,false,false",
        ),
        (
            "[[1].hasOwnProperty('length'), 'ab'.hasOwnProperty('length'), 'ab'.hasOwnProperty(1), Object.hasOwn(() => 1, 'name'), Object.hasOwn(class { static x = 1 }, 'x'), Object.hasOwn(new Uint8Array(1), 0), Object.hasOwn(new Uint8Array(1), 'length')].join()",
            "true,true,true,true,true,true,false",
        ),
        (
            "const p = new Proxy({}, { getOwnPropertyDescriptor(t, k) { return { value: 1, configurable: true, enumerable: k === 'x' } } }); [p.hasOwnProperty('q'), p.propertyIsEnumerable('q'), p.propertyIsEnumerable('x')].join()",
            "true,false,true",
        ),
        (
            "const o = Object.defineProperty({ a: 1 }, 'h', { value: 1 }); [o.propertyIsEnumerable('a'), o.propertyIsEnumerable('h'), [1].propertyIsEnumerable('length'), o.hasOwnProperty('h')].join()",
            "true,false,false,true",
        ),
        (
            "const f = o => { let s = ''; for (const k in o) s += k; return s }; [f({ a: 1, b: 2 }), f([7, 8]), f('xy'), f(Object.assign([1], { z: 1 })), f({ [Symbol()]: 1, q: 1 }), f(Object.create({ p: 1 }, { h: { value: 1 }, e: { value: 1, enumerable: true } }))].join()",
            "ab,01,01,0z,q,ep",
        ),
        (
            "const f = o => { let s = ''; for (const k in o) s += k + ' '; return s }; const hidden = [3, 4]; hidden.b = 1; Object.defineProperty(hidden, 'h', { value: 1 }); hidden[7] = 1; hidden.a = 1; class C { #p = 1; q = 2; get r() { return 1 } } const many = {}; for (let i = 0; i < 60; i++) many['k' + i] = i; const gone = { a: 1, b: 2, 5: 1, c: 3 }; delete gone.b; gone.b = 1; [f(hidden), f([, 1]), f(new C), f(many).length, f(gone), f({}), f([]), f({ get x() { return 1 } })].join('|')",
            "0 1 7 b a |1 |q |230|5 a c b |||x ",
        ),
        (
            "const o = { a: 1, b: 2, c: 3 }; let s = ''; for (const k in o) { s += k; delete o.b; o.d = 1 } s",
            "ac",
        ),
        (
            "const o = { a: 1, b: 2 }; let s = ''; for (const k in o) { s += k; Object.defineProperty(o, 'b', { enumerable: false }) } s",
            "a",
        ),
        ("const o = { a: 1, b: 2 }; let s = ''; for (const k in o) { s += k; o.c = 1 } s", "ab"),
    ]);
}

#[test]
fn strings_that_name_properties_are_compared() {
    check(&[
        (
            "const o = { alpha: 1, beta: 2, 12: 3 }; const [n, a, b] = Object.keys(o), x = 'al' + 'pha', y = ['be', 'ta'].join(''); o[x]; o[y]; o['1' + '2']; [a === x, b === y, a === y, n === '12', n === '012', a === 'alphb', a !== 'alpha'].join()",
            "true,true,false,true,false,false,false",
        ),
        (
            "const o = {}, s = k => { switch (k) { case 'one': return 1; case 'two': return 2 } return 0 }; let n = ''; for (const k of ['one', 'two', 'six']) { o[k] = 1; n += s(k) } for (const k in o) n += s(k); n",
            "120120",
        ),
    ]);
}

#[test]
fn joined_arrays() {
    check(&[
        (
            "[['a', 'b'].join(), ['a', null, undefined, 'b'].join('-'), [].join('x'), [''].join('x'), ['a'].join('x'), ['a', 'b'].join('')].join('|')",
            "a,b|a---b|||a|ab",
        ),
        (
            "[['é', 'b'].join('ü'), ['a', '\\u4e00'].join('-'), ['a', 'b'].join('\\u4e00').length].join('|')",
            "éüb|a-一|3",
        ),
        (
            "[1, -0, 1.5, 1e21, NaN, 10, true, 'x', [1, [2]], {}].join(' ')",
            "1 0 1.5 1e+21 NaN 10 true x 1,2 [object Object]",
        ),
        ("Array.prototype[1] = 'p'; const s = ['a', , 'b'].join(); delete Array.prototype[1]; s", "a,p,b"),
        ("const a = ['x', 'y']; a.length = 3; a.join() + Array(3).join('ab')", "x,y,abab"),
        (
            "const long = 'x'.repeat(20) + 'y'.repeat(20); [long + 'a', long + 'b'].join('') === long + 'a' + long + 'b'",
            "true",
        ),
        ("[Symbol()].join()", "throws TypeError: Cannot convert a Symbol value to a string"),
        ("const a = ['a', 'b']; a.push(a); a.join()", "a,b,"),
    ]);
}

#[test]
fn templates() {
    let long = format!("const a = 1; `{}`.length", "${a}-".repeat(200));
    check(&[
        (
            "const a = 1, b = ''; [`${a}`, `${b}`, `${b}${b}`, ``, `x`, `${a}${b}x`, `${b}${a}`, `<${a}>${null}${undefined}${true}`].map(s => typeof s + s).join()",
            "string1,string,string,string,stringx,string1x,string1,string<1>nullundefinedtrue",
        ),
        (&long, "400"),
        (
            "const s = 'x'.repeat(200); [`${s}${s}`.length, `a${s}b${s}c`.at(-1), `${s}` === s, `é${1}\\u4e00${s}`.length].join()",
            "400,c,true,203",
        ),
        (
            "const log = [], o = n => ({ toString() { log.push(n); return n } }); `${o(1)}${(log.push('x'), o(2))}` + log.join()",
            "121,x,2",
        ),
        ("`a${Symbol()}`", "throws TypeError: Cannot convert a Symbol value to a string"),
        ("let s = 'q'; for (let i = 0; i < 5; i++) s = `${s}${i}${s}`; s.length", "63"),
        ("const f = (a, b) => `${a}${`(${b}${`[${a}]`})`}`; f(1, 2)", "1(2[1])"),
        (
            "function* g() { return `${yield 1}-${yield 2}` } const i = g(); i.next(); i.next('a'); i.next('b').value",
            "a-b",
        ),
        (
            "let big = 'x'.repeat(2 ** 20); for (let i = 0; i < 8; i++) big += big; try { `${big}${big}` } catch (e) { e.name + ': ' + e.message }",
            "RangeError: Invalid string length",
        ),
    ]);
}

#[test]
fn arguments_passed_on() {
    check(&[
        (
            "function g(...a) { return [this.x, ...a].join() } function f() { return g.apply(this, arguments) } [f.call({ x: 1 }), f.call({ x: 1 }, 2, 3)].join(';')",
            "1;1,2,3",
        ),
        ("function f() { return Math.max.apply(Math, arguments) } f(1, 5, 2)", "5"),
        (
            "function f() { return g.bind(1).apply(null, arguments) } function g(a, b) { return a + b } f(1, 2)",
            "3",
        ),
        (
            "const o = { apply(t, list) { return t + list.length + list[0] } }; function f() { return o.apply(1, arguments) } f(4, 5)",
            "7",
        ),
        (
            "function f() { return arguments[0].apply(null, arguments) } f(function () { return arguments.length }, 1)",
            "2",
        ),
        ("function f() { try { (1).apply(null, arguments) } catch (e) { return e.name } } f()", "TypeError"),
        // An `apply` that changes what it gets changes the parameters.
        (
            "const o = { apply(t, list) { list[0] = 5 } }; function f(a) { o.apply(0, arguments); return a } f(1)",
            "5",
        ),
        (
            "const o = { apply(t, list) { list[0] = 5; throw 0 } }; function f(a) { try { return o.apply(0, arguments) } catch { return a } } f(1)",
            "5",
        ),
        (
            "let g; const o = { apply(t, list) { list[0] = 5; return g() } }; function f(a) { g = () => a; return o.apply(0, arguments) } f(1)",
            "5",
        ),
        (
            "const o = { apply(t, list) { return list } }; function f(a) { return a ? o.apply(0, arguments) : a } f(1, 2)[1]",
            "2",
        ),
        ("function f(g) { return g?.apply(null, arguments) } [f(), f(() => 1)].join()", ",1"),
        ("function f(a) { a = 9; return g.apply(null, arguments) } function g(a) { return a } f(1)", "9"),
        (
            "'use strict'; function g(n) { return n ? f(n - 1) : 'end' } function f() { return g.apply(undefined, arguments) } f(30000)",
            "end",
        ),
        (
            "const p = new Proxy(function (a) { return a }, {}); function f() { return p.apply(null, arguments) } f(3)",
            "3",
        ),
        // Lists that come last.
        (
            "function f(...a) { return a.join() } const l = [2, 3]; [f(...l), f(1, ...l), f(1, ...[]), f(...'ab'), f(...new Set([4])), f(...l, 1)].join(';')",
            "2,3;1,2,3;1;a,b;4;2,3,1",
        ),
        ("function F(...a) { this.a = a } [new F(...[1, 2]).a, new F(0, ...[1]).a].join(';')", "1,2;0,1"),
        ("new (1)(...[1])", "throws TypeError: 1 is not a constructor"),
        ("const o = { x: 1, f(a, b) { return this.x + a + b } }; o.f(1, ...[2]) + o['f'](...[1, 1])", "7"),
        (
            "const seen = []; const it = { *[Symbol.iterator]() { seen.push('it'); yield 1 } }; try { (void 0)((seen.push('a'), 0), ...it) } catch (e) { seen.push(e.name) } seen.join()",
            "a,it,TypeError",
        ),
        ("function f() { return arguments.length } const l = [1, , 3]; f(...l) + f(0, ...l)", "7"),
        (
            "function f(a) { return a } Array.prototype[Symbol.iterator] = function* () { yield 'own' }; f(...[1])",
            "own",
        ),
        ("f(...Array(300000)); function f() {}", "throws RangeError: Too many arguments"),
        ("'use strict'; function f(n, ...l) { return n ? f(n - 1, ...l) : l.join() } f(30000, 1, 2)", "1,2"),
    ]);
}

#[test]
fn bound_functions_put_their_arguments_first() {
    check(&[
        (
            "function f(...a) { return [this.x, ...a].join() } const b = f.bind({ x: 0 }, 1, 2); [b(), b(3), b(3, 4, 5)].join(';')",
            "0,1,2;0,1,2,3;0,1,2,3,4,5",
        ),
        (
            "function f() { return [this.x, arguments.length, arguments[0]].join() } f.bind({ x: 1 })(7, 8)",
            "1,2,7",
        ),
        ("function f(...a) { return [this, ...a].join() } f.bind(1, 2).bind(3, 4)(5)", "1,2,4,5"),
        (
            "function F(a, b) { this.s = a + b; this.t = new.target === F } const b = F.bind(null, 'x'); const o = new b('y'); [o.s, o.t, o instanceof b].join()",
            "xy,true,true",
        ),
        ("[3, 1, 2].map(x => Math.max.bind(null, 2)(x)).join()", "3,2,2"),
    ]);
}

#[test]
fn cached_global_reads() {
    check(&[
        ("var g=1; function read(){return g} let a=read(); g=-0; [a,1/read()]", "1,-Infinity"),
        ("let g='x'; function read(){return g} let a=read(); g=null; [a,read()===null]", "x,true"),
        (
            "globalThis.g=2; function read(){return g} let a=read();
          Object.defineProperty(globalThis,'g',{get(){return ++a}});
          [read(),read()]",
            "3,4",
        ),
        (
            "function read(){return g} read(); let g=1",
            "throws ReferenceError: Cannot access 'g' before initialization",
        ),
    ]);
}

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
fn writing_computed_properties() {
    check(&[
        // An inherited writable property gets a new descriptor on the receiver.
        // Replacing an own value keeps its attributes, even when sealed.
        (
            "const p = Object.defineProperty({}, 'x', { value: 1, writable: true });
             const o = Object.create(p), s = Symbol();
             Object.defineProperty(o, 'y', { value: 0, writable: true });
             const source = { x: 2, y: 3 };
             for (const k in source) o[k] = source[k];
             o[s] = 4;
             const x = Object.getOwnPropertyDescriptor(o, 'x');
             Object.seal(o);
             o[s] = 5;
             [p.x, o.x, x.writable, x.enumerable, x.configurable, o.y, Object.keys(o), o[s]]",
            "1,2,true,true,true,3,x,5",
        ),
        (
            "const o = Object.create(Object.freeze({ x: 1 }));
             function write(k) { 'use strict'; try { o[k] = 2 } catch (e) { return e.name } }
             const blocked = write('x');
             Object.preventExtensions(o);
             [blocked, o.x, Object.hasOwn(o, 'x'), write('y'), Object.hasOwn(o, 'y')]",
            "TypeError,1,false,TypeError,false",
        ),
        // Adding a key to a prototype must invalidate cached misses.
        (
            "const p = {}, o = Object.create(p), read = () => o.x, k = 'x';
             const missing = read() === undefined;
             p[k] = 1;
             const inherited = read();
             Object.defineProperty(p, k, { set(v) { this.seen = v } });
             o[k] = 2;
             [missing, inherited, o.seen, Object.hasOwn(o, k)]",
            "true,1,2,false",
        ),
        (
            "const log = [];
             const p = new Proxy({}, { set(t, k, v, r) { log.push(k, v, r === o); return true } });
             const o = Object.create(Object.create(p));
             Object.assign(o, { x: 3 });
             [log, Object.hasOwn(o, 'x')]",
            "x,3,true,false",
        ),
        (
            "const base = { x: 1 }, receiver = {};
             [Reflect.set(base, 'x', 2, receiver), base.x, receiver.x, Reflect.set(Object.freeze(base), 'x', 3)]",
            "true,1,2,false",
        ),
    ]);
}

/// Places in the code remember where they found a getter or setter.
#[test]
fn getters_and_setters_change_after_use() {
    // Each runs one place in the code before and after a change.
    let read = |change: &str| {
        format!(
            "class A {{ get x() {{ return 'got ' + this.n }} }} class B extends A {{}}\
            const o = new B; o.n = 1; const read = () => o.x;\
            const before = [read(), read()]; {change}; before + ';' + [read(), read()]"
        )
    };
    let write = |change: &str| {
        format!(
            "const log = []; class A {{ set x(v) {{ log.push(v) }} }} class B extends A {{}}\
            const o = new B; const write = v => {{ 'use strict'; try {{ o.x = v }} catch (e) {{ log.push(e.name) }} }};\
            write(1); write(2); {change}; write(3); write(4); log + ';' + Object.keys(o) + ';' + (o.x ?? '')"
        )
    };
    let same = |before: &str| ["got 1", "got 1"].join(",") + ";" + before;
    let cases = [
        (read("o.n = 2"), same("got 2,got 2")),
        (read("Object.defineProperty(A.prototype, 'x', { get: () => 'other' })"), same("other,other")),
        (read("Object.defineProperty(A.prototype, 'x', { value: 5 })"), same("5,5")),
        (read("Object.defineProperty(A.prototype, 'x', { get: undefined })"), same(",")),
        (read("Object.defineProperty(B.prototype, 'x', { value: 'near' })"), same("near,near")),
        (read("Object.defineProperty(o, 'x', { get() { return 'own' } })"), same("own,own")),
        (read("delete A.prototype.x"), same(",")),
        (read("Object.setPrototypeOf(B.prototype, { x: 6 })"), same("6,6")),
        (read("Object.setPrototypeOf(o, null)"), same(",")),
        (write("0"), "1,2,3,4;;".to_owned()),
        (
            write("Object.defineProperty(A.prototype, 'x', { set(v) { log.push(-v) } })"),
            "1,2,-3,-4;;".to_owned(),
        ),
        (
            write("Object.defineProperty(A.prototype, 'x', { set: undefined, get: () => 7 })"),
            "1,2,TypeError,TypeError;;7".to_owned(),
        ),
        (
            write("Object.defineProperty(A.prototype, 'x', { value: 5, writable: true })"),
            "1,2;x;4".to_owned(),
        ),
        (
            write("Object.defineProperty(A.prototype, 'x', { value: 5, writable: false })"),
            "1,2,TypeError,TypeError;;5".to_owned(),
        ),
        (
            write("Object.defineProperty(B.prototype, 'x', { value: 5, writable: true })"),
            "1,2;x;4".to_owned(),
        ),
        (write("delete A.prototype.x"), "1,2;x;4".to_owned()),
    ];
    for (source, expected) in &cases {
        check(&[(source, expected)]);
    }
    check(&[
        // Primitives have getters on their prototypes, which see them as they are.
        (
            "Object.defineProperty(String.prototype, 'me', { get() { 'use strict'; return typeof this } });\
          const f = v => v.me; [f('a'), f('b'), f({ me: 1 }), f('c')]",
            "string,string,1,string",
        ),
        // One place that sees many kinds of objects.
        (
            "const all = [{ a: 1 }, { b: 0, a: 2 }, { get a() { return 3 } }, { __proto__: { get a() { return 4 } } }, {}, 'text', [5]];\
          const f = v => v.a; const once = () => all.map(f) + ''; [once(), once() === once()]",
            "1,2,3,4,,,,true",
        ),
        (
            "const l = v => v.length; const all = ['four', [1, 2], { length: 9 }, () => 0, new String('ab'), new Uint8Array(3), {}];\
          all.map(l) + ';' + all.map(l)",
            "4,2,9,0,2,3,;4,2,9,0,2,3,",
        ),
        // Reading a function's own special getters still depends on the function.
        (
            "const f = g => { try { return g.caller } catch (e) { return e.name } };\
          [f(function () { 'use strict' }), f(() => 0), f(class {})]",
            "TypeError,TypeError,TypeError",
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
fn traps_are_held_to_what_their_target_has() {
    let fixed = "const t = {}; Object.defineProperty(t, 'a', { value: 1 }); t.b = 2;";
    check(&[
        (
            &format!(
                "{fixed} const p = new Proxy(t, {{ get: (t, k, r) => k === 'a' ? 1 : [k, r === p].join() }}); [p.a, p.b, p.c]"
            ),
            "1,b,true,c,true",
        ),
        (
            &format!("{fixed} new Proxy(t, {{ get: () => 5 }}).a"),
            "throws TypeError: 'get' on proxy: the trap result for property 'a' is inconsistent with the target",
        ),
        // What the trap itself does to the target counts.
        (
            "new Proxy({}, { get(t, k) { Object.defineProperty(t, k, { value: 1, configurable: false }); return 2 } }).a",
            "throws TypeError: 'get' on proxy: the trap result for property 'a' is inconsistent with the target",
        ),
        (
            &format!(
                "{fixed} 'use strict'; const p = new Proxy(t, {{ set: () => true }}); p.b = 5; p.c = 6; [t.b, t.c, Reflect.set(p, 'b', 1)]"
            ),
            "2,,true",
        ),
        (
            &format!("{fixed} new Proxy(t, {{ set: () => true }}).a = 5"),
            "throws TypeError: 'set' on proxy: the trap result for property 'a' is inconsistent with the target",
        ),
        // The length of an array can be written, so the trap may say what it wants, until it is frozen.
        ("new Proxy([1, 2], { get: () => 7 }).length", "7"),
        (
            "new Proxy(Object.freeze([1, 2]), { get: () => 7 }).length",
            "throws TypeError: 'get' on proxy: the trap result for property 'length' is inconsistent with the target",
        ),
        (
            "const p = new Proxy([1, 2], { get: (t, k) => k === 'length' ? t.length : k }); [p.length, p[0], p[5]]",
            "2,0,5",
        ),
        (
            "const p = new Proxy(new Proxy({ a: 1 }, { get: (t, k) => t[k] + 1 }), { get: (t, k) => t[k] + 1 }); p.a",
            "3",
        ),
    ]);
}

#[test]
fn instances_get_the_prototype_of_the_moment() {
    check(&[
        ("function F() {} const a = new F, old = F.prototype; F.prototype = { x: 1 }; const b = new F; F.prototype = 5; const c = new F;
          [a instanceof Object, Object.getPrototypeOf(a) === old, b.x, Object.getPrototypeOf(c) === Object.prototype]", "true,true,1,true"),
        ("class A {} class B extends A {} const make = C => new C; [A, B, A, B].map(C => Object.getPrototypeOf(make(C)) === C.prototype)",
            "true,true,true,true"),
        ("class A { constructor() { this.t = new.target.name } } function N() {} N.prototype = null;
          const o = Reflect.construct(A, [], N); [o.t, Object.getPrototypeOf(o) === Object.prototype]", "N,true"),
        ("let n = 0; const P = new Proxy(function () {}, { get(t, k) { if (k === 'prototype') n++; return t[k] } }); new P; new P; n", "2"),
        ("let n = 0; const f = function () {}.bind(); Object.defineProperty(f, 'prototype', { get() { n++; return Array.prototype } });
          const o = [1, 2].map(() => Reflect.construct(Object, [], f)); [n, o.every(o => o instanceof Array)]", "2,true"),
    ]);
}

#[test]
fn products_and_quotients() {
    check(&[
        (
            "const f = x => [x * 2, x / 2, x * x, x / x, 6 / x].join(); [3, '4', null, true, [8], 'a', { valueOf: () => 2 }].map(f).join(' ')",
            "6,1.5,9,1,2 8,2,16,1,1.5 0,0,0,NaN,Infinity 2,0.5,1,1,6 16,4,64,1,0.75 NaN,NaN,NaN,NaN,NaN 4,1,4,1,3",
        ),
        (
            "const f = x => x / 0, g = x => x * -0; [f(1), f(-1), f(0), 1 / g(1), 1 / g(-1), 1 / (0 / -5)]",
            "Infinity,-Infinity,NaN,-Infinity,Infinity,-Infinity",
        ),
        ("const f = (a, b) => [a * b, a / b, a * 3n, a / 2n].join(); f(7n, 2n)", "14,3,21,3"),
        ("const f = a => a * 2; try { f(1n) } catch (e) { e.name }", "TypeError"),
        ("const f = a => a / 0n; try { f(1n) } catch (e) { e.name }", "RangeError"),
        (
            "const log = [], o = n => ({ valueOf() { log.push(n); return n } }); [o(6) / o(3), o(2) * o(4), log]",
            "2,8,6,3,2,4",
        ),
    ]);
}

#[test]
fn literals_make_objects() {
    check(&[
        (
            "const log = [], see = v => (log.push(v), v);
             const f = i => ({ b: see(i), a: see(i + 1), 'c d': see(i + 2), e: { b: see(i + 3) } });
             [JSON.stringify(f(1)), JSON.stringify(f(5)), log].join()",
            r#"{"b":1,"a":2,"c d":3,"e":{"b":4}},{"b":5,"a":6,"c d":7,"e":{"b":8}},1,2,3,4,5,6,7,8"#,
        ),
        // Each object is one of its own.
        ("const f = () => ({ a: 1, b: 2 }); const x = f(), y = f(); x.a = 5; delete x.b; x.c = 3; [JSON.stringify([x, y, f()])].join()",
            r#"[{"a":5,"c":3},{"a":1,"b":2},{"a":1,"b":2}]"#),
        ("const f = () => ({ a: 1, b: 2 }); const x = Object.freeze(f()); [Object.isFrozen(x), Object.isFrozen(f()), Object.isExtensible(f())]",
            "true,false,true"),
        ("Object.getOwnPropertyNames({ b: 1, 2: 2, a: 3, 1: 4 }).join('')", "12ba"),
        ("JSON.stringify([{ a: 1, b: 2, a: 3 }, { a: 1, get a() { return 2 } }, { a: 1, ['a']: 4 }])",
            r#"[{"a":3,"b":2},{"a":2},{"a":4}]"#),
        ("const { f, g, C, h } = { f: () => 1, g: function () {}, C: class {}, h: (() => 1) }; [f.name, g.name, C.name, h.name]", "f,g,C,h"),
        // Setters of what it inherits from do not see it, nor does its prototype change.
        ("Object.defineProperty(Object.prototype, 'k', { set() { throw 1 }, configurable: true });
          const o = { k: 1, l: 2 }; delete Object.prototype.k; [o.k, Object.hasOwn(o, 'k')]", "1,true"),
        ("const __proto__ = null, o = { a: 1, __proto__ }, p = { a: 1, __proto__: null };
          [Object.getPrototypeOf(o) === Object.prototype, Object.hasOwn(o, '__proto__'), Object.getPrototypeOf(p)]", "true,true,"),
        ("const f = x => { try { return { a: 1, b: x.y } } catch (e) { return { a: e.name } } }; [f({ y: 2 }).b, f().a]", "2,TypeError"),
        ("function* g() { return { a: yield 1, b: yield 2 } } const i = g(); i.next(); i.next('x'); JSON.stringify(i.next('y').value)",
            r#"{"a":"x","b":"y"}"#),
        ("(async () => JSON.stringify({ a: await 1, b: await 2, c: [await 3] }))()", r#"{"a":1,"b":2,"c":[3]}"#),
        ("const f = n => ({ n, inner: n ? f(n - 1) : null }); JSON.stringify(f(2))",
            r#"{"n":2,"inner":{"n":1,"inner":{"n":0,"inner":null}}}"#),
        ("const o = { a: 1, b: 2, c: 3, d: 4, e: 5, f: 6 }; o.g = 7; Object.values(o).join('')", "1234567"),
    ]);
}

#[test]
fn literals_make_objects_while_garbage_is_collected() {
    let source = "const f = i => ({ id: i, text: 'x' + i, inner: { list: [i, 'y' + i] } });
        let all = []; for (let i = 0; i < 40; i++) { all.push(f(i)); if (i % 9 === 0) all = all.slice(-3) }
        JSON.stringify(all.slice(-1))";
    for stress_gc in [1, 2, 3] {
        let limits = spook_js::Limits { stress_gc, ..spook_js::Limits::default() };
        let mut vm = spook_js::Vm::new(Box::new(spook_js::NoHooks), limits);
        assert_eq!(
            common::run_in(&mut vm, source),
            r#"[{"id":39,"text":"x39","inner":{"list":[39,"y39"]}}]"#,
            "{stress_gc}"
        );
    }
}

#[test]
fn conditions_look_at_properties() {
    let values = "[0, -0, NaN, 1, '', 'a', null, undefined, false, true, 0n, 1n, {}, [], Symbol()]";
    let yes = "false,false,false,true,false,true,false,false,false,true,false,true,true,true,true";
    let no = "true,true,true,false,true,false,true,true,true,false,true,false,false,false,false";
    let by = |body: &str| format!("{values}.map(a => {{ const o = {{ a, b: 1 }}; {body} }}).join()");
    check(&[
        (&by("if (o.a) return true; return false"), yes),
        (&by("if (!o.a) return true; return false"), no),
        (&by("if (o.b && o.a) return true; else return false"), yes),
        (&by("if (!(o.missing || o.a)) return true; else return false"), no),
        (&by("return [5].concat(o.a ? true : false)[1]"), yes),
        (&by("for (; !o.a; ) { return true } return false"), no),
        (&by("while (o.a) return true; return false"), yes),
        ("let n = 0; const o = { get a() { return ++n > 2 } }; while (!o.a); n", "3"),
        ("let n = 3; const o = { get length() { return n-- } }; let k = 0; while (o.length) k++; k", "3"),
        (
            "const f = x => { if (x.length) return 1; return 0 }; [f('a'), f(''), f([]), f([1]), f(5), f({ length: 1 })]",
            "1,0,0,1,0,1",
        ),
        (
            "function A() {} A.prototype.a = 1; const f = o => { if (o.a) return 1; return 0 };
          [f(new A), f(new A), (A.prototype.a = 0, f(new A)), (delete A.prototype.a, f(new A)), f({ a: 2 })]",
            "1,1,0,0,1",
        ),
        (
            "const f = o => { if (o.a.b) return 1; return 0 }; try { f({}) } catch (e) { e.message }",
            "Cannot read properties of undefined (reading 'b')",
        ),
        (
            "try { (o => { if (o.a) return 1 })(null) } catch (e) { e.message }",
            "Cannot read properties of null (reading 'a')",
        ),
        (
            "const f = o => { try { if (o.a) return 1 } catch { return 2 } finally { if (o) return 3 } return 4 }; [f(null), f({})]",
            "2,3",
        ),
    ]);
}

#[test]
fn conditions_compare_values() {
    // Each comparison as a condition, by hand and as a value.
    let source = "
        const object = {}, symbol = Symbol(), big = 10n ** 20n;
        const values = [0, -0, 1, NaN, '', 'a', 'a' + '', '1', null, undefined, false, true, object, symbol, 1n, big, 10n ** 20n];
        let wrong = 0, equal = 0;
        for (const a of values) for (const b of values) {
            const same = (a, b) => typeof a === typeof b && (Object.is(a, b) || (a === 0 && b === 0)) && !Object.is(a, NaN);
            const results = [];
            if (a === b) results.push(1); else results.push(0);
            if (a !== b) results.push(0); else results.push(1);
            if (!(a === b)) results.push(0); else results.push(1);
            results.push(a === b ? 1 : 0, Number(a === b), Number(!(a !== b)));
            const expected = Number(same(a, b));
            equal += expected;
            if (results.some(result => result !== expected)) wrong++;
        }
        const constants = values.map(v => {
            const out = [];
            if (v === 0) out.push('zero');
            if (v !== null) out.push('some');
            if (v === undefined) out.push('undefined');
            if (v === 'a') out.push('a');
            if (v !== true && v === false) out.push('false');
            if (v === 1n) out.push('big');
            return out.join('+');
        });
        let less = '';
        for (const [a, b] of [[1, 2], [2, 1], [1, 1], [NaN, 1], [1, NaN], [-0, 0], ['a', 'b'], ['b', 'a'], ['2', 10], [1n, 2], [null, 1], [undefined, 1]]) {
            if (a < b) less += 1; else less += 0;
            if (!(a < b)) less += 'n'; else less += 'y';
        }
        [wrong, equal, constants.join(), less].join(' ')";
    let expected = "0 22 zero+some,zero+some,some,some,some,some+a,some+a,some,,some+undefined,some+false,some,some,some,some+big,some,some \
         1y0n0n0n0n0n1y0n1y1y1y0n";
    check(&[(source, expected)]);
}

#[test]
fn calls_give_functions_what_they_expect() {
    check(&[
        // Too few arguments, too many, and what earlier calls left behind.
        (
            "function f(a, b) { var c, d; const seen = [a, b, c, d].join(); [a, b, c, d] = [1, 2, 3, 4]; return seen }
             [f(5, 6, 7, 8), f(9), f(), [f(5, 6, 7, 8), f(9), f()]].join(' ')",
            "5,6,, 9,,, ,,, 5,6,,,9,,,,,,,",
        ),
        ("function f() { return typeof this } function g() { 'use strict'; return typeof this } [f(), g()]", "object,undefined"),
        ("function f() { 'use strict'; return this } [f.call(1), f(), { f }.f() === f()]", "1,,false"),
        ("function f(...rest) { return rest.length } [f(), f(1, 2), Math.max(1, f(1, 2, 3))]", "0,2,3"),
        ("let n = 0; const g = () => ++n, f = (a, b, c) => [c, b, a].join(); f(g(), g(), g())", "3,2,1"),
        ("let a = 1, b = 2; const f = (...all) => all.join(); f(b, a, a, b, 5, 'x', b)", "2,1,1,2,5,x,2"),
        ("const f = (a, b) => a + b, g = x => f(x, f(x, x)); let y = 4; g(y) + f(y, y = 1)", "17"),
        ("const f = n => { if (n) return f(n - 1) + 1; return 0 }; f(500)", "500"),
        ("const f = () => { return }, g = () => {}, h = () => false, i = () => -0; [f(), g(), h(), 1 / i()]", ",,false,-Infinity"),
        ("function F() { this.x = 1; return null } function G() { return 5 } [new F().x, typeof new G()]", "1,object"),
        ("let x; x()", "throws TypeError: undefined is not a function"),
        ("(function () { 'use strict'; const o = {}; o.f(1) })()", "throws TypeError: undefined is not a function"),
    ]);
}

#[test]
fn errors_in_functions_end_the_loops_around() {
    for source in ["for (;;) (function () { ) })", "while (1) x => { ) }", "do ({ m() { ) } }); while (1)"] {
        assert!(common::run(source).starts_with("throws SyntaxError"), "{source}");
    }
}

/// Reads at one place, twice each, so that the second one can use what the
/// first one found out. `Reflect.get` knows nothing of that.
const READS: &str = "const read = (o, k) => o[k];
    const see = (o, k) => {
        const all = [read(o, k), read(o, k), Reflect.get(o, k)];
        if (!Object.is(all[0], all[2]) || !Object.is(all[1], all[2])) throw Error(`${String(k)}: ${all.map(String)}`);
        return all[0];
    };";

#[test]
fn computed_reads_see_what_changed_since_the_last_one() {
    // Each kind of object, all with the same changes between reads at the same place.
    let changes = "const log = [];
        for (const make of [() => ({}), () => [1, 2], () => function () {}, () => () => 1, () => new Date(0),
            () => /a/, () => new Map(), () => new Uint8Array(2), () => new String('ab'), () => Error('e'),
            () => new Proxy({}, {}), () => new (class { #p = 1 })(), () => Promise.resolve(),
            () => (function () { return arguments })(1)]) {
            const above = Object.create(Object.getPrototypeOf(make())), out = [];
            const [o, other] = [make(), make()].map(o => Object.setPrototypeOf(o, above));
            const look = k => out.push(see(o, k), see(other, k));
            look('x');
            o.x = 1; look('x');
            o.x = 2; look('x');
            delete o.x; look('x');
            above.x = 3; look('x');
            o.x = undefined; look('x');
            delete o.x; look('x');
            Object.defineProperty(o, 'x', { get() { return this === o ? 4 : 5 }, configurable: true }); look('x');
            Object.defineProperty(o, 'x', { value: 6 }); look('x');
            delete o.x; look('x');
            Object.defineProperty(above, 'x', { get() { return this === o ? 7 : 8 }, configurable: true }); look('x');
            Object.defineProperty(above, 'x', { set(v) {}, get: undefined }); look('x');
            delete above.x; look('x');
            const top = Object.getPrototypeOf(above);
            top.x = 9; look('x');
            above.x = 10; look('x');
            delete above.x; look('x');
            delete top.x; look('x');
            Object.setPrototypeOf(above, { x: 11 }); look('x');
            Object.setPrototypeOf(o, new Proxy({}, { get: (t, k, r) => r === o ? 12 : 13 })); look('x');
            Object.setPrototypeOf(o, null); look('x');
            log.push(out.join());
        }
        new Set(log).size + ' ' + log[0]";
    let expected = "1 ,,1,,2,,,,3,3,,3,3,3,4,3,6,3,3,3,7,8,,,,,9,9,10,10,9,9,,,11,11,12,11,,11";
    assert_eq!(common::run(&format!("{READS} {changes}")), expected);
}

#[test]
fn computed_reads_of_special_names_are_those_of_now() {
    let check = |cases: &[(&str, &str)]| {
        for (source, expected) in cases {
            assert_eq!(common::run(&format!("{READS} {source}")), *expected, "{source}");
        }
    };
    check(&[
        (
            "const a = [1, 2], out = [see(a, 'length')]; a.push(3); out.push(see(a, 'length')); a.length = 1; out.push(see(a, 'length'), see([], 'length'), see('abc'.split(''), 'length'), see(x => x, 'length'), see(Object.create([1, 2]), 'length'), see({ length: 7 }, 'length'), see({}, 'length')); out.join()",
            "2,3,1,0,3,1,2,7,",
        ),
        (
            "const t = new Uint8Array([5, 6]), out = []; for (const k of ['length', '0', '1', '2', '-0', '1.5', 'NaN', 'x', 0, 2]) out.push(see(t, k)); t.x = 1; Object.defineProperty(t, 'length', { value: 9, configurable: true }); out.push(see(t, 'x'), see(t, 'length')); delete t.length; Uint8Array.prototype['-0'] = 1; Uint8Array.prototype['2'] = 1; out.push(see(t, 'length'), see(t, '-0'), see(t, '2')); out.join()",
            "2,5,6,,,,,,5,,1,9,2,,",
        ),
        (
            "const b = new ArrayBuffer(4, { maxByteLength: 8 }), t = new Uint8Array(b), out = [see(t, 'length')]; b.resize(8); out.push(see(t, 'length')); b.transfer(); out.push(see(t, 'length'), see(t, 'byteLength')); out.join()",
            "4,8,0,0",
        ),
        (
            "let n = 0; const p = new Proxy({ x: 1 }, { get: (t, k) => k === 'y' ? ++n : t[k] }), out = [read(p, 'x'), read(p, 'y'), read(p, 'y')]; p.x = 2; out.push(read(p, 'x')); const below = Object.create(p); out.push(read(below, 'y'), read(below, 'y')); below.y = 0; out.push(read(below, 'y')); delete below.y; out.push(read(below, 'y')); const { proxy, revoke } = Proxy.revocable({ x: 3 }, {}); out.push(read(proxy, 'x')); revoke(); try { read(proxy, 'x') } catch (e) { out.push(e.name) } out.join()",
            "1,1,2,2,3,4,0,5,3,TypeError",
        ),
        (
            "let n = 0; const o = { get x() { return ++n } }, below = Object.create(o); [read(o, 'x'), read(below, 'x'), read(below, 'x'), read(o, 'x')].join()",
            "1,2,3,4",
        ),
        // A shape can lose its name to another object that had the same one.
        (
            "const s = Symbol(), make = () => ({ a: 1, [s]: 2, b: 3 }), one = make(), two = make(), out = [see(one, s), see(two, 'b')]; delete one[s]; out.push(see(one, s), see(two, s), see(one, 'b'), see(two, 'b')); two.b = 4; out.push(see(one, 'b'), see(two, 'b')); out.join()",
            "2,3,,2,3,3,3,4",
        ),
        (
            "const f = function () {}, out = [see(f, 'prototype') === f.prototype, see(f, 'name')]; f.prototype = 1; out.push(see(f, 'prototype')); delete f.name; out.push(see(f, 'name')); class C { static name = 'own' } out.push(see(C, 'name'), see(C, 'length')); out.join()",
            "true,f,1,,own,0",
        ),
        (
            "const out = []; for (const o of ['ab', 1, true, Symbol.iterator, 1n]) { out.push(see(Object(o), 'x')); Object.getPrototypeOf(o).x = typeof o; out.push(read(o, 'x'), see(Object(o), 'x')); delete Object.getPrototypeOf(o).x; out.push(read(o, 'x')) } out.join()",
            ",string,string,,,number,number,,,boolean,boolean,,,symbol,symbol,,,bigint,bigint,",
        ),
        (
            "function f(x) { const o = arguments, out = [see(o, 'length'), see(o, 'callee') === f]; o.length = 5; delete o.callee; out.push(see(o, 'length'), see(o, 'callee')); return out.join() } f(1, 2)",
            "2,true,5,",
        ),
    ]);
}
