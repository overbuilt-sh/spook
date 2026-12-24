// Arrays by index and through their methods.
const size = 20000;
function run() {
    const a = [];
    for (let i = 0; i < size; i++) a.push((i * 7919) % size);
    let sum = 0;
    for (let round = 0; round < 5; round++) for (let i = 0; i < a.length; i++) sum += a[i];
    for (let i = 1; i < a.length; i++) a[i] = (a[i] + a[i - 1]) % size;
    const b = a.map(n => n + 1).filter(n => n % 3 === 0);
    sum += b.reduce((x, y) => x + y, 0) + b.indexOf(-1) + (b.includes(7) ? 1 : 0);
    b.forEach((n, i) => { sum += n ^ i; });
    const sorted = a.slice(0, 5000).sort((x, y) => x - y);
    sum += sorted[10] + sorted.concat(b).length + a.some(n => n < 0) + a.findIndex(n => n === 5);
    while (b.length > 100) b.pop();
    while (b.length) sum += b.shift();
    return sum;
}
