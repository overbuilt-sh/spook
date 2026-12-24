// Functions that make functions, and variables they share.
function counter(start) {
    let n = start;
    const step = 2;
    return { up: () => (n += step), down: () => (n -= 1), get: () => n };
}
const compose = (...fs) => x => fs.reduce((value, f) => f(value), x);
function run() {
    let sum = 0;
    for (let i = 0; i < 10000; i++) {
        const c = counter(i);
        for (let k = 0; k < 5; k++) { c.up(); c.down(); }
        sum += c.get();
    }
    const f = compose(x => x + 1, x => x * 2, x => x - 3);
    for (let i = 0; i < 20000; i++) sum = (sum + f(i)) % 1000003;
    return sum;
}
