const keys = ["left", "top", "right", "bottom"];
const rows = Array.from({length: 256}, (_, i) => ({left:i, top:i+1, right:i+2, bottom:i+3}));
function sum() {
    let total = 0;
    for (let i = 0; i < 1048576; ++i)
        total += rows[i & 255][keys[i & 3]];
    return total;
}
const samples = [];
for (let i = 0; i < 7; ++i) {
    const start = Date.now();
    if (sum() !== 129 * 1048576) throw Error("computed read mismatch");
    samples.push(Date.now() - start);
}
print("Median ms:", samples.sort((a,b) => a-b)[3]);
print("complete");
