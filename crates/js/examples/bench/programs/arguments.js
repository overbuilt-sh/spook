// Functions that look at all their arguments, pass them on, or take the rest of them.
function sum() { let n = 0; for (let i = 0; i < arguments.length; i++) n += arguments[i]; return n; }
function pick(a, b) { return arguments.length > 1 ? a + b : a; }
function forward() { return sum.apply(this, arguments); }
function rest(first, ...others) { return sum(first, ...others); }
function run() {
    let n = 0;
    for (let i = 0; i < 40000; i++) n += sum(i, 1, 2) + pick(i) + pick(i, 1) + forward(i, 1) + rest(i, 1, 2);
    return n;
}
