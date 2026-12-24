// Promises, async functions and generators.
let total = 0;
async function leaf(n) { return n; }
async function work(n) {
    let sum = 0;
    for (let i = 0; i < n; i++) sum += await leaf(i);
    await Promise.all([leaf(1), leaf(2), 3]);
    try { await Promise.reject(4); } catch (e) { sum += e; }
    return sum;
}
function* numbers(n) { for (let i = 0; i < n; i++) yield i; }
function run() {
    for (let i = 0; i < 100; i++) work(50).then(n => { total += n; });
    let chain = Promise.resolve(0);
    for (let i = 0; i < 2000; i++) chain = chain.then(n => n + 1);
    let sum = 0;
    for (const n of numbers(20000)) sum += n;
    return sum;
}
