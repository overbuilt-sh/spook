// Measure only the joins, with inputs allocated before the clock starts.
for (const count of [16, 256, 2048]) {
    const parts = Array.from({length: count}, (_, i) => [i, i + 1, i + 2, i + 3]);
    const runs = 65536 / count;
    const times = [];
    for (let sample = 0; sample < 7; sample++) {
        let sum = 0;
        const start = Date.now();
        for (let i = 0; i < runs; i++) {
            const result = [].concat(...parts);
            sum += result.length + result[0] + result[result.length - 1];
        }
        times.push(Date.now() - start);
        if (sum !== runs * (count * 5 + 2)) throw Error("wrong concatenation");
    }
    times.sort((a, b) => a - b);
    print(count, "arrays,", runs, "joins, median ms:", times[3]);
}
print("complete");
