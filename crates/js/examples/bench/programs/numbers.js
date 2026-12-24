// Integer and floating point arithmetic in loops.
function run() {
    let hash = 5381;
    for (let i = 0; i < 300000; i++) { hash = ((hash << 5) + hash + (i & 255)) | 0; hash ^= hash >>> 7; }
    let inside = 0;
    for (let y = 0; y < 40; y++) {
        for (let x = 0; x < 40; x++) {
            const cr = x / 20 - 1.5, ci = y / 20 - 1;
            let zr = 0, zi = 0, n = 0;
            while (n < 50 && zr * zr + zi * zi < 4) { const t = zr * zr - zi * zi + cr; zi = 2 * zr * zi + ci; zr = t; n++; }
            inside += n;
        }
    }
    return hash + inside + Math.floor(Math.sqrt(inside)) + Math.max(3, inside) + Math.min(1, inside);
}
