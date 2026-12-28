var dx = 3, dy = 4, scale = 2;
function accumulate() {
    let sum = 0;
    for (let i = 0; i < 1048576; ++i)
        sum += (dx + dy) * scale;
    return sum;
}
const samples = [];
for (let i = 0; i < 9; ++i) {
    dx = i;
    const start = Date.now();
    if (accumulate() !== (i + 4) * 2 * 1048576) throw Error("global mismatch");
    samples.push(Date.now() - start);
}
print("Median ms:", samples.sort((a,b) => a-b)[4]);
print("complete");
