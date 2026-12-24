// Reads and writes named properties of objects with a few shapes.
function Vector(x, y, z) { this.x = x; this.y = y; this.z = z; this.next = null; }
const points = [];
for (let i = 0; i < 1000; i++) points.push(i % 3 ? new Vector(i, 1, 2) : { z: 1, y: 2, x: i, next: null });
function run() {
    let sum = 0;
    for (let round = 0; round < 200; round++) {
        for (let i = 0; i < points.length; i++) {
            const p = points[i];
            p.y = p.y + 1;
            p.z = p.x + p.y;
            sum += p.z - p.x;
            if (p.next !== null) sum++;
        }
    }
    for (const p of points) p.y = 1;
    return sum;
}
