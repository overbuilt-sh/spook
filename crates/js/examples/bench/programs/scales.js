// Values turned into places on a chart: divisions, products and rounding.
const values = Array.from({ length: 2000 }, (_, i) => (i * 7919) % 1000 / 3);
const scale = (low, high, size) => value => (value - low) / (high - low) * size;
function run() {
    const place = scale(0, 334, 800);
    let sum = 0, last = 0;
    for (let round = 0; round < 20; round++) {
        for (let i = 0; i < values.length; i++) {
            const x = i / values.length * 640, y = place(values[i]);
            const middle = (last + y) / 2, near = Math.round(x * 2) / 2;
            sum += near - middle * 0.5;
            last = y;
        }
    }
    return Math.round(sum);
}
