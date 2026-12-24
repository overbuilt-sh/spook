// Small functions, recursion, and methods.
function fib(n) { return n < 2 ? n : fib(n - 1) + fib(n - 2); }
function add(a, b, c) { return a + b + c; }
const math = { twice(n) { return this.base + n * 2; }, base: 1 };
function run() {
    let sum = fib(22);
    for (let i = 0; i < 100000; i++) {
        sum = add(sum, i, 1) % 1000003;
        sum += math.twice(i);
        if (add(i, 1)) sum++;
        sum = sum | 0;
    }
    return sum;
}
