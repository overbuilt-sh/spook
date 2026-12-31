// Calls that end with a list to spread, mostly the rest parameter of the caller.
function add(a, b, c) { return a + b + (c | 0); }
class Pair { constructor(a, b) { this.a = a; this.b = b; } }
const target = { add, x: 1 };
function pass(...list) { return target.add(...list); }
function curry(first, ...list) { return add(first, ...list); }
function make(...list) { return new Pair(...list); }
function run() {
    let n = 0;
    const known = [1, 2, 3];
    for (let i = 0; i < 40000; i++) n += pass(i, 1) + curry(i, 1, 2) + make(i, 2).b + add(...known);
    return n;
}
