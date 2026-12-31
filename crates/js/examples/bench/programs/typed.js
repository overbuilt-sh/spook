// Numbers in typed arrays, as code that draws, decodes or measures keeps them.
const size = 4096;
const times = new Float64Array(size), values = new Float32Array(size), bytes = new Uint8Array(size), counts = new Int32Array(256);
function run() {
    for (let i = 0; i < times.length; i++) { times[i] = i * 1.5; values[i] = i / 7; bytes[i] = i * 31; }
    counts.fill(0);
    let sum = 0;
    for (let round = 0; round < 10; round++) {
        for (let i = 0; i < size; i++) { sum += times[i] * values[i]; counts[bytes[i]]++; }
    }
    for (let i = 0; i < counts.length; i++) sum += counts[i] * i;
    return Math.round(sum);
}
