//! The standard library.

mod common;
use common::check;

#[test]
fn objects() {
    check(&[
        ("Object.keys({ b: 1, 1: 1, a: 1, 0: 1 })", "0,1,b,a"),
        ("Object.entries(Object.fromEntries([['a', 1], ['b', 2]]))", "a,1,b,2"),
        (
            "'use strict'; Object.freeze([1]).push(2)",
            "throws TypeError: Cannot add property 1, [object Array] is not extensible",
        ),
        ("const o = {}; Object.defineProperty(o, 'x', { get: () => 4 }); [o.x, JSON.stringify(o)]", "4,{}"),
        ("Object.groupBy([1, 2, 3], x => x % 2 ? 'odd' : 'even').odd", "1,3"),
        ("Object.is(-0, 0) || Object.is(NaN, NaN)", "true"),
        ("({ __proto__: { x: 1 } }).x", "1"),
        ("structuredClone", "throws ReferenceError: structuredClone is not defined"),
    ]);
}

#[test]
fn arrays() {
    check(&[
        ("[3, 1, 10, 2].sort()", "1,10,2,3"),
        ("[3, 1, 10, 2].sort((a, b) => a - b)", "1,2,3,10"),
        ("const a = [1, 2, 3, 4]; [a.splice(1, 2, 'x'), a]", "2,3,1,x,4"),
        ("[1, [2, [3, [4]]]].flat(Infinity).length", "4"),
        ("const a = []; a[5] = 1; [a.length, 3 in a, a.findLastIndex(x => x)]", "6,false,5"),
        ("const a = [1, 2, 3]; a.length = 1; a", "1"),
        ("[1, 2, 3].at(-1) + [1, 2, 3].indexOf(4)", "2"),
        ("[...[1, 2, 3].toReversed(), ...[3, 1].toSorted(), ...[1, 2].with(0, 9)]", "3,2,1,1,3,9,2"),
        ("Array.from({ length: 3 }, (_, i) => i * i)", "0,1,4"),
        ("[[1, 2], [3]].reduce((a, b) => a.concat(b))", "1,2,3"),
        ("const a = [, 2].concat([3], [4]); [0 in a, a.length, a[3]]", "false,4,4"),
        (
            "const a = [, 2]; Object.setPrototypeOf(a, {0: 7}); [1].concat(a, [3])",
            "1,7,2,3",
        ),
        (
            "const out = []; class A extends Array { static get [Symbol.species]() { return function(){return out} } }
             const a = new A(1,2); const b = [3]; Object.defineProperty(b, Symbol.isConcatSpreadable,
             {get(){delete out[0]; return true}}); a.concat(b,[4]); [0 in out, out.length, out[3]]",
            "false,4,4",
        ),
        ("Array.fromAsync([1, Promise.resolve(2)])", "1,2"),
        (
            "const a = []; for (let k = 2; k < 2 ** 32; k *= 2) a[k - 2] = k; [a.length, a[2 ** 30 - 2] === 2 ** 30, Object.keys(a).length]",
            "2147483647,true,31",
        ),
        ("new Array(-1)", "throws RangeError: Invalid array length"),
        ("const a = [, 1]; [a.map(x => 2).length, 0 in a.map(x => 2)]", "2,false"),
    ]);
}

#[test]
fn elements_are_read_from_wherever_they_are() {
    check(&[
        // The list changes while it is read.
        (
            "const a = [1, 2, 3], out = [];
             for (let i = 0; i < a.length; i++) { out.push(a[i]); if (i == 0) a.pop(); if (i == 1) a[3] = 9 }
             [out.length, String(out[2]), out[3]]",
            "4,undefined,9",
        ),
        // Holes show what the prototype has there.
        (
            "const a = [1, , 3];
             Object.setPrototypeOf(a, Object.create(Array.prototype, { 1: { get() { return this.length * 10 } } }));
             [a[1], 1 in a, a.indexOf(3), a.indexOf(30), a[7] === undefined]",
            "30,true,2,1,true",
        ),
        (
            "const o = { 0: 'a', 2: 'c', __proto__: { 1: 'b', get 3() { return this[0] + 'd' } } };
             [o[0], o[1], o[2], o[3], o[4] === undefined, o[-1] === undefined]",
            "a,b,c,ad,true,true",
        ),
        ("const a = [1, 2]; Object.defineProperty(a, 0, { get: () => 5 }); [a[0], a[1]]", "5,2"),
        // Typed arrays never look further.
        (
            "const t = new Uint8Array([1, 2]);
             Object.setPrototypeOf(t, new Proxy({}, { get() { throw new Error('asked') } }));
             [t[1], t[5] === undefined, t[-1] === undefined]",
            "2,true,true",
        ),
        (
            "const b = new ArrayBuffer(4, { maxByteLength: 8 }), t = new Uint8Array(b);
             t[3] = 7; const before = t[3]; b.resize(2); [before, t[3] === undefined, t.length]",
            "7,true,2",
        ),
        (
            "const a = [1]; [a[1] === undefined, a[2 ** 32 - 2] === undefined, a[2 ** 32 - 1] === undefined,
             a['0'], a['00'] === undefined]",
            "true,true,true,1,true",
        ),
    ]);
}

#[test]
fn sparse_array_mutations() {
    check(&[
        (
            "const a = new Array(4);
             Object.defineProperty(a, 0, {get() { a[2] = 7; a[4] = 9; return 1 }});
             const b = a.concat(); [b.length, b[0], 1 in b, b[2], 4 in b]",
            "4,1,false,7,false",
        ),
        (
            "const a = new Array(4);
             Object.defineProperty(a, 1, {get() { Object.setPrototypeOf(a, {0: 8, 3: 5}); return 2 }});
             const b = a.concat(); [0 in b, b[1], b[3]]",
            "false,2,5",
        ),
        (
            "const a = new Array(6);
             Object.defineProperty(a, 3, {configurable: true, get() { a[5] = 1; return 3 }});
             a.sort(); [a.length, a[0], a[1], 3 in a, 5 in a]",
            "6,1,3,false,false",
        ),
    ]);
}

#[test]
fn strings() {
    check(&[
        ("'😀'.length + [...'😀'].length", "3"),
        ("'abc'.at(-1) + 'abc'.slice(-2, -1) + 'abc'.substring(2, 0)", "cbab"),
        ("'a-b-c'.replaceAll('-', (m, i) => i) + 'x'.padStart(3, 'ab')", "a1b3cabx"),
        ("'a1b22'.split(/(\\d+)/)", "a,1,b,22,"),
        ("'ΑΣ'.toLowerCase() + 'straße'.toUpperCase()", "αςSTRASSE"),
        ("'\\u1E9B\\u0323'.normalize('NFKC')", "ṩ"),
        ("['\\ud800'.isWellFormed(), '\\ud800'.toWellFormed() == '\\ufffd']", "false,true"),
        ("['é', 'z', 'a'].sort((a, b) => a.localeCompare(b))", "a,é,z"),
        ("' \\u00a0x\\n'.trim().length", "1"),
        ("String.raw`\\n`.length", "2"),
        ("let s = ''; for (let i = 0; i < 1e5; i++) s += 'é'; s.length", "100000"),
    ]);
}

#[test]
fn numbers_math_and_bigint() {
    check(&[
        (
            "[1e21, 1e-7, 123456789012345680000, -0, 5e-324, 1.7976931348623157e308].map(String)",
            "1e+21,1e-7,123456789012345680000,0,5e-324,1.7976931348623157e+308",
        ),
        (
            "[(1.005).toFixed(2), (1e21).toFixed(1), (0.000001234).toExponential(2), (123.456).toPrecision(4)]",
            "1.00,1e+21,1.23e-6,123.5",
        ),
        ("[(255).toString(16), (0.5).toString(2), (-7.25).toString(8)]", "ff,0.1,-7.2"),
        (
            "[parseInt('0x1fz'), parseInt('12px'), parseFloat('3.14abc'), Number(''), Number('1_0')]",
            "31,12,3.14,0,NaN",
        ),
        (
            "[Math.round(-0.5), Math.hypot(3, 4), Math.sign(-3), Math.clz32(1), Math.imul(0xffffffff, 5), Math.trunc(-1.7)]",
            "0,5,-1,31,-5,-1",
        ),
        ("[BigInt.asUintN(8, 257n), BigInt.asIntN(8, 255n), BigInt('0xff')]", "1,-1,255"),
        ("(2n ** 64n).toString(36)", "3w5e11264sgsg"),
        (
            "BigInt(1.5)",
            "throws RangeError: The number cannot be converted to a BigInt because it is not an integer",
        ),
    ]);
}

#[test]
fn json() {
    check(&[
        (
            "JSON.stringify({ a: [1, 'x\\n\\ud800', null, undefined, () => 1], b: undefined, c: new Date(0), d: NaN })",
            r#"{"a":[1,"x\n\ud800",null,null,null],"c":"1970-01-01T00:00:00.000Z","d":null}"#,
        ),
        (
            "JSON.stringify({ a: [1, { b: 2 }], c: {} }, null, 1)",
            "{\n \"a\": [\n  1,\n  {\n   \"b\": 2\n  }\n ],\n \"c\": {}\n}",
        ),
        (
            "JSON.parse('{\"a\": [1, 2, {\"b\": \"\\\\u0041\"}]}', (k, v) => k === '0' ? v + 1 : v).a[2].b",
            "A",
        ),
        ("const o = JSON.parse('{\"__proto__\": 1}'); Object.keys(o)", "__proto__"),
        (
            "const a = []; a.push(a); JSON.stringify(a)",
            "throws TypeError: Converting circular structure to JSON",
        ),
        ("JSON.stringify({ toJSON() { return [this.x] }, x: 1 })", "[1]"),
    ]);
    for text in ["{a:1}", "[1,]", "01", "'a'", "\\\"\\n\\\"", "1 2", "", "nul"] {
        let result = common::run(&format!("JSON.parse(\"{text}\")"));
        assert!(result.starts_with("throws SyntaxError"), "{text}: {result}");
    }
}

#[test]
fn collections_and_weak_references() {
    check(&[
        ("const m = new Map([[NaN, 1], [0, 2]]); [m.get(NaN), m.get(-0), m.size]", "1,2,2"),
        (
            "const s = new Set([1, 2, 3]); const r = []; for (const x of s) { r.push(x); if (x < 3) s.delete(x + 1); if (x == 1) s.add(9) } r",
            "1,3,9",
        ),
        (
            "[...new Set([1, 2, 3]).intersection(new Set([2, 3, 4])), ...new Set([1]).union(new Set([2]))]",
            "2,3,1,2",
        ),
        ("Map.groupBy([1, 2, 3], x => x % 2).get(1)", "1,3"),
        (
            "const k = {}; const w = new WeakMap([[k, 1]]); [w.get(k), w.has({}), new WeakRef(k).deref() === k]",
            "1,false,true",
        ),
        ("new WeakSet([1])", "throws TypeError: Invalid value used as weak key: 1"),
    ]);
}

#[test]
fn regular_expressions() {
    check(&[
        ("'2024-05-06'.replace(/(?<y>\\d+)-(?<m>\\d+)-(?<d>\\d+)/, '$<d>/$<m>/$1')", "06/05/2024"),
        ("/(?<=\\$)\\d+(?!\\d|\\.)/.exec('a$42 $7.5')[0]", "42"),
        ("[...'aBcB'.matchAll(/b/gi)].map(m => m.index)", "1,3"),
        ("/^.$/u.test('😀') + '|' + /^.$/.test('😀')", "true|false"),
        ("/\\p{Script=Greek}+/u.exec('abc αβγ')[0]", "αβγ"),
        ("/[\\p{L}--[a-z]]/v.exec('abÇ')[0]", "Ç"),
        ("/^\\p{RGI_Emoji}$/v.test('👩‍👩‍👧')", "true"),
        ("/(a*)*b/.test('aaaaaaaaaaaaaaaaaaaab')", "true"),
        ("/(?:(a)|b)*/.exec('ab')[1] === undefined", "true"),
        ("const r = /a/y; [r.test('ba'), r.lastIndex = 1, r.test('ba'), r.lastIndex]", "false,1,true,2"),
        ("/a(?<n>b)/d.exec('xab').indices.groups.n", "2,3"),
        ("/(?i:A)b/.test('ab') + '|' + /(?i:A)b/.test('aB')", "true|false"),
        ("/\\bfoo\\b/.source + /x/gimsuy.flags", "\\bfoo\\bgimsuy"),
        ("RegExp('[')", "throws SyntaxError: Invalid regular expression: /[/: Unterminated character class"),
        ("'x'.replace(/x/, '$&$`$\\'$$')", "x$"),
    ]);
}

#[test]
fn dates() {
    check(&[
        ("new Date(Date.UTC(2024, 1, 29, 12)).toISOString()", "2024-02-29T12:00:00.000Z"),
        (
            "[Date.parse('2024-01-01'), Date.parse('Thu, 01 Jan 1970 00:00:01 GMT'), Date.parse('x')]",
            "1704067200000,1000,NaN",
        ),
        ("const d = new Date(2024, 0, 31); d.setMonth(1); [d.getMonth(), d.getDate()]", "2,2"),
        ("new Date(NaN).toISOString()", "throws RangeError: Invalid time value"),
        ("new Date(8.64e15 + 1).getTime()", "NaN"),
    ]);
}

#[test]
fn promises() {
    check(&[
        ("Promise.all([1, Promise.resolve(2)])", "1,2"),
        ("Promise.allSettled([Promise.reject(1), 2]).then(r => r.map(x => x.status))", "rejected,fulfilled"),
        ("Promise.any([Promise.reject(1)]).catch(e => e.constructor.name + e.errors)", "AggregateError1"),
        ("Promise.race([new Promise(() => {}), Promise.resolve(3)])", "3"),
        ("Promise.reject(1).finally(() => 2)", "rejects 1"),
        (
            "const { promise, resolve } = Promise.withResolvers(); resolve({ then(f) { f('t') } }); promise",
            "t",
        ),
        (
            "const p = Promise.resolve().then(() => p); p",
            "rejects TypeError: Chaining cycle detected for promise #<Promise>",
        ),
    ]);
}

#[test]
fn proxies_symbols_and_iterators() {
    check(&[
        (
            "const p = new Proxy({}, { get: (t, k) => k, has: () => true, ownKeys: () => ['z'], getOwnPropertyDescriptor: () => ({ configurable: true, enumerable: true }) }); [p.foo, 'x' in p, Object.keys(p)]",
            "foo,true,z",
        ),
        (
            "new Proxy(Object.freeze({ a: 1 }), { get: () => 2 }).a",
            "throws TypeError: 'get' on proxy: the trap result for property 'a' is inconsistent with the target",
        ),
        (
            "const { proxy, revoke } = Proxy.revocable({}, {}); revoke(); proxy.x",
            "throws TypeError: Cannot perform 'get' on a proxy that has been revoked",
        ),
        ("Reflect.construct(function () { this.t = new.target }, [], Array).t === Array", "true"),
        ("[1, 2, 3, 4].values().filter(x => x % 2).map(x => x * 2).toArray()", "2,6"),
        (
            "[Symbol.for('a') === Symbol.for('a'), Symbol('d').description, `${String(Symbol('q'))}`]",
            "true,d,Symbol(q)",
        ),
        ("`${Symbol()}`", "throws TypeError: Cannot convert a Symbol value to a string"),
        ("({ [Symbol.toPrimitive]: h => h }) + '' + +{ [Symbol.toPrimitive]: h => 4 }", "default4"),
    ]);
}

#[test]
fn elements_of_typed_arrays() {
    check(&[
        (
            "const values = [-1.5, 300, 2 ** 31, 2 ** 40 + 5, NaN, 0.5, 254.5, -0];
             [Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array]
                 .map(T => { const a = new T(8); for (let i = 0; i < 8; i++) a[i] = values[i]; let s = []; for (let i = 0; i < 9; i++) s.push(a[i]); return s.join() }).join(';')",
            "-1,44,0,5,0,0,-2,0,;255,44,0,5,0,0,254,0,;0,255,255,255,0,0,254,0,;-1,300,0,5,0,0,254,0,;65535,300,0,5,0,0,254,0,;-1,300,-2147483648,5,0,0,254,0,;4294967295,300,2147483648,5,0,0,254,0,;-1.5,300,2147483648,1099511627776,NaN,0.5,254.5,0,;-1.5,300,2147483648,1099511627781,NaN,0.5,254.5,0,",
        ),
        (
            "const b = new ArrayBuffer(8, { maxByteLength: 16 }), all = new Uint8Array(b), some = new Uint8Array(b, 2, 4), rest = new Uint16Array(b, 4);
             all[2] = 7; const log = [some[0], some[4], some.length, rest.length]; b.resize(5); some[0] = 9;
             log.push(some[0], some.length, all[2], rest.length, all[5]); b.resize(16); log.push(some[0], rest.length, all.length); log.join()",
            "7,,4,2,,0,7,0,,7,6,16",
        ),
        ("const b = new ArrayBuffer(4), a = new Uint8Array(b); a[0] = 1; b.transfer(); a[0] = 2; [a[0], a.length, 0 in a].join()", ",0,false"),
        ("const a = new Uint8Array(2); a[5] = 1; a[-1] = 1; a['1.5'] = 1; a[0] = { valueOf() { return 7 } }; a[1] = '8'; Object.keys(a) + ':' + a", "0,1:7,8"),
        ("const a = new BigInt64Array(1); a[0] = 5n; let e = ''; try { a[0] = 1 } catch (x) { e = x.name } a[0] + e", "5TypeError"),
        ("Object.defineProperty(Uint8Array.prototype, 'length', { value: 9, configurable: true }); const f = a => a.length; [f(new Uint8Array(1)), f(new Int8Array(2))].join()", "9,2"),
        ("const f = a => a.length; const a = new Uint8Array(3), s = [f(a), f(a)]; Object.defineProperty(a, 'length', { value: 5 }); s.push(f(a), f(new Uint8Array(4))); s.join()", "3,3,5,4"),
        ("const g = (a, k) => [a.x, a.Infinity, a.NaN, a.name].join(); Object.prototype.Infinity = 1; Object.prototype.x = 2; const a = new Uint8Array(1); g(a) + g(a)", "2,,,2,,,"),
        ("const f = new Float64Array(1), u = new Uint32Array(f.buffer); u[0] = 1; u[1] = 0xFFFC0001; const x = f[0]; [x, typeof x].join()", "NaN,number"),
    ]);
}

#[test]
fn typed_arrays_and_buffers() {
    check(&[
        (
            "const b = new ArrayBuffer(8); new DataView(b).setInt16(1, -2); new Uint8Array(b)",
            "0,255,254,0,0,0,0,0",
        ),
        (
            "[new Uint8Array([-1, 256, 1.9]), new Uint8ClampedArray([-1, 256, 1.5]), new Float32Array([0.1])[0]]",
            "255,0,1,0,255,2,0.10000000149011612",
        ),
        ("const a = new Int32Array([3, 1, 2]); a.sort(); a.subarray(1).fill(9); a", "1,9,9"),
        (
            "const b = new ArrayBuffer(4, { maxByteLength: 8 }); const a = new Uint8Array(b); b.resize(6); a.length",
            "6",
        ),
        (
            "const b = new ArrayBuffer(4); const c = b.transfer(); [b.detached, c.byteLength, new Uint8Array(c).length]",
            "true,4,4",
        ),
        ("new BigInt64Array([2n ** 63n])[0]", "-9223372036854775808"),
        ("Uint8Array.fromBase64('AQID').toHex()", "010203"),
        ("new Uint8Array(2 ** 53)", "throws RangeError: Invalid index or length"),
    ]);
}

#[test]
fn errors_and_globals() {
    check(&[
        ("new Error('m', { cause: 1 }).cause", "1"),
        (
            "function a() { b() } function b() { throw new Error('x') } try { a() } catch (e) { e.stack.split('\\n').length >= 3 && /at b .*test.js:1:\\d+/.test(e.stack) }",
            "true",
        ),
        // The first line says what happened.
        ("new TypeError('m').stack.split('\\n')[0]", "TypeError: m"),
        (
            "class X extends Error { constructor() { super('m'); this.name = 'X' } } new X().stack.split('\\n')[0]",
            "X: m",
        ),
        ("{ const o = { message: 'q' }; Error.captureStackTrace(o); o.stack.split('\\n')[0] }", "Error: q"),
        ("{ const e = new Error(''); e.message = Symbol(); e.stack.split('\\n')[0] }", "Error"),
        ("[encodeURIComponent('a b&ü'), decodeURI('%41%2F'), escape('ü')]", "a%20b%26%C3%BC,A%2F,%FC"),
        ("decodeURIComponent('%')", "throws URIError: URI malformed"),
        ("[isNaN('x'), isFinite('1'), globalThis === this]", "true,true,true"),
        ("new Function('a', 'b', 'return a + b')(1, 2)", "3"),
    ]);
}

#[test]
fn iterators_come_in_groups() {
    check(&[
        ("JSON.stringify([...[1, 2, 3].values().chunks(2)])", "[[1,2],[3]]"),
        ("JSON.stringify([...[1, 2, 3].values().windows(2)])", "[[1,2],[2,3]]"),
        ("[...[1].values().windows(2)].length", "0"),
        ("JSON.stringify([...[1].values().windows(2, 'allow-partial')])", "[[1]]"),
    ]);
}

#[test]
fn own_properties_are_listed_and_copied() {
    check(&[
        (
            "const o = { b: 1, a: 2, c: 3 }; delete o.a; o.a = 4; [Object.keys(o), Object.values(o), Object.entries(o)].join(';')",
            "b,c,a;1,3,4;b,1,c,3,a,4",
        ),
        ("const o = { a: 1, 2: 'two', 1: 'one' }; Object.entries(o).join(';')", "1,one;2,two;a,1"),
        ("const o = { a: 1, get b() { return this.a + 1 } }; Object.entries(o).join(';')", "a,1;b,2"),
        (
            "const o = { a: 1, get b() { delete this.c; return 2 }, c: 3 }; Object.keys(o) + ';' + Object.values(o)",
            "a,b,c;1,2",
        ),
        (
            "const o = { a: 1, b: 2 }; Object.defineProperty(o, 'a', { enumerable: false }); Object.keys(o) + ';' + Object.keys({ ...o }) + ';' + Object.keys(Object.assign({}, o))",
            "b;b;b",
        ),
        (
            "const s = Symbol(), o = { [s]: 1, a: 2 }; Object.keys(o).length + ',' + Object.assign({}, o)[s] + ',' + (({ a, ...rest }) => rest[s])(o)",
            "1,1,1",
        ),
        (
            "class A { #p = 1; q = 2; static has(o) { return #p in o } } const o = Object.assign({}, new A()); [Object.keys(new A()), Object.keys(o), A.has(o)].join(';')",
            "q;q;false",
        ),
        ("const { a, ...rest } = { a: 1, b: 2, c: 3 }; JSON.stringify(rest)", r#"{"b":2,"c":3}"#),
        // Setters of the target that change the source.
        (
            "const from = { a: 1, b: 2, c: 3 }; const to = { set a(v) { delete from.b; from.c = 4 } }; Object.assign(to, from); [to.b, to.c].join()",
            ",4",
        ),
        (
            "const from = { a: 1, b: 2 }; const to = { set a(v) { Object.defineProperty(from, 'b', { get: () => 'got' }) } }; Object.assign(to, from).b",
            "got",
        ),
        (
            "const from = { a: 1, b: 2 }; const to = { set a(v) { from.b = 5; from.d = 6 } }; Object.assign(to, from); [to.b, to.d].join()",
            "5,",
        ),
        (
            "let seen = []; const to = Object.create({ set x(v) { seen.push(v) } }); for (const x of [1, 2, 3]) Object.assign(to, { x }); seen + ';' + Object.keys(to)",
            "1,2,3;",
        ),
        (
            "'use strict'; Object.assign(Object.freeze({ a: 1 }), { a: 2 })",
            "throws TypeError: Cannot assign to read only property 'a' of [object Object]",
        ),
        (
            "const make = () => ({ a: 1 }); Object.assign(make(), { b: 2 }); const p = Object.preventExtensions(make()); try { Object.assign(p, { b: 2 }) } catch (e) { e.name + ('b' in p) }",
            "TypeErrorfalse",
        ),
        ("const o = Object.assign([1, 2], { length: 1, x: 3 }); [o.length, o, o.x].join(';')", "1;1;3"),
        (
            "const o = {}; for (let i = 0; i < 100; i++) Object.assign(o, { ['k' + i]: i, last: i }); [Object.keys(o).length, o.k99, o.last].join()",
            "101,99,99",
        ),
    ]);
}

#[test]
fn arrays_are_searched_and_filled() {
    check(&[
        (
            "const o = {}, a = [1, 'x', null, undefined, true, o, NaN, -0, 2n]; [a.indexOf(1), a.indexOf('x'), a.indexOf(null), a.indexOf(undefined), a.indexOf(true), a.indexOf(o), a.indexOf(NaN), a.indexOf(0), a.indexOf(2n), a.indexOf({})].join()",
            "0,1,2,3,4,5,-1,7,8,-1",
        ),
        (
            "const a = [1, NaN, -0, 'a' + 'b']; [a.includes(NaN), a.includes(0), a.includes('ab'), a.includes('1'), a.includes(undefined)].join()",
            "true,true,true,false,false",
        ),
        (
            "const o = {}, a = [o, o, o]; [a.indexOf(o, 1), a.indexOf(o, -1), a.indexOf(o, 3), a.includes(o, 9)].join()",
            "1,2,-1,false",
        ),
        ("const a = [1, , 3]; [a.indexOf(undefined), a.includes(undefined)].join()", "-1,true"),
        // The array gets shorter while the start is converted.
        ("const a = [1, 2, 3]; a.includes(undefined, { valueOf() { a.length = 1; return 0 } })", "true"),
        ("const a = [1, 2, 3]; a.indexOf(3, { valueOf() { a.length = 1; return 0 } })", "-1"),
        ("const a = [1, 2, 3, 4].filter(x => x % 2); a.push(5); [a.length, a].join(';')", "3;1,3,5"),
        (
            "class A extends Array {} const a = A.from([1, 2, 3]).filter(x => x > 1); [a instanceof A, a.length, a].join(';')",
            "true;2;2,3",
        ),
        (
            "Array.from({ length: 3 }, (_, i) => i * 2).join() + Array.from(new Set([1, 1, 2])).length",
            "0,2,42",
        ),
        (
            "Array.from.call(function () { return Object.freeze([]) }, [1])",
            "throws TypeError: Cannot define property 0",
        ),
        ("[[1, [2, [3]]], 4].flat().length + ',' + [1, 2].flatMap(x => [x, [x]]).length", "3,4"),
        // The result can be changed by the callback.
        (
            "let made; class A extends Array { constructor(...a) { super(...a); made = this } } const a = new A(1, 2, 3).filter((x, i) => { if (i == 1) made.length = 0; return true }); [a.length, 0 in a, a[1], a[2]].join()",
            "3,false,2,3",
        ),
    ]);
}

#[test]
fn regular_expressions_are_used_directly_only_if_nobody_can_tell() {
    check(&[
        (
            "['a1b22c'.split(/\\d+/), 'a1b22c'.split(/(\\d)+/, 3), 'a1b'.split(/\\d/, 0).length, ''.split(/x/).length, ''.split(/(?:)/).length].join(';')",
            "a,b,c;a,1,b;0;1;0",
        ),
        ("const r = /b/y; r.lastIndex = 1; ['abab'.split(r), r.lastIndex].join(';')", "a,a,;1"),
        ("'a\u{1F600}b'.split(/(?:)/u).length + ',' + 'aXbxc'.split(/x/i)", "3,a,b,c"),
        ("'a,b'.split(/,/, { valueOf() { RegExp.prototype.exec = () => null; return 5 } }).length", "1"),
        (
            "const r = /,/; r.constructor = { [Symbol.species]: function (p, f) { return { exec: () => null, f } } }; 'a,b'.split(r).length",
            "1",
        ),
        (
            "let seen; class R extends RegExp { constructor(p, f) { super(p, f); seen = f } } 'a,b'.split(new R(',', 'ig')) + ';' + seen",
            "a,b;giy",
        ),
        (
            "const r = /,/g; Object.defineProperty(r, 'flags', { value: '' }); 'a,b,c'.replace(r, '-')",
            "a-b,c",
        ),
        (
            "Object.defineProperty(RegExp.prototype, 'global', { get: () => false }); 'a,b,c'.match(/,/g).length + 'a,b,c'.replace(/,/g, '-')",
            "1a-b,c",
        ),
        (
            "const a = /x/gi, b = new RegExp(a), c = new RegExp(a, 'y'); a.lastIndex = 2; [b, b.lastIndex, c, c.test('xX'), c.lastIndex, 'X'.match(b)].join()",
            "/x/gi,0,/x/y,true,1,X",
        ),
        (
            "const r = /a/, s = new RegExp(r); r.compile('b'); [s.test('a'), r.test('a'), new RegExp(r).test('b')].join()",
            "true,false,true",
        ),
        (
            "/(b)(c)?/.exec('abd'); const first = RegExp.$1 + RegExp.lastMatch; /d/.exec('abd'); [first, RegExp.$1, RegExp.leftContext].join()",
            "bb,,ab",
        ),
        ("'a-b'.replace(/-(b)/, (m, one, at, all) => [m, one, at, all].join('|'))", "a-b|b|1|a-b"),
    ]);
}

#[test]
fn promises_are_combined_by_name() {
    check(&[
        ("Promise.allKeyed({ b: 1, a: Promise.resolve(2) }).then(JSON.stringify)", r#"{"b":1,"a":2}"#),
        ("Promise.allKeyed({ a: Promise.reject('no') })", "rejects no"),
        ("Promise.allSettledKeyed({ a: Promise.reject('no') }).then(r => r.a.reason)", "no"),
    ]);
}

#[test]
fn replacements_too_long_for_memory() {
    check(&[
        (
            "'1'.repeat(2 ** 20).replace(/(.+)/, '$1'.repeat(2 ** 16))",
            "throws RangeError: Invalid string length",
        ),
        (
            "'1'.repeat(2 ** 20).replace('1', \"$'\".repeat(2 ** 16))",
            "throws RangeError: Invalid string length",
        ),
    ]);
}
