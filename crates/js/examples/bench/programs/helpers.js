// Many calls of small functions that hardly do anything themselves, as in minified code.
const isObject = value => typeof value === "object" && value !== null;
const pick = (object, name, other) => (isObject(object) ? object[name] : other);
function clamp(value, low, high) { return value < low ? low : value > high ? high : value; }
function noop() {}
function none() { return null; }
function yes() { return true; }
class Range {
    constructor(low, high) { this.low = low; this.high = high; }
    limit(value) { return clamp(value, this.low, this.high); }
    has(value, other) { return this.limit(value) === value || other; }
}
function run() {
    const range = new Range(10, 90), object = { size: 3 };
    let sum = 0;
    for (let i = 0; i < 50000; i++) {
        noop(i, sum);
        sum += range.limit(i % 100) + pick(object, "size", 1) + pick(null, "size", 1);
        if (yes() && none() === null && range.has(i, false)) sum++;
    }
    return sum;
}
