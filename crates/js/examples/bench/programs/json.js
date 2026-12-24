// JSON in both directions.
const data = { items: [] };
for (let i = 0; i < 1000; i++) {
    data.items.push({ id: i, name: "Item " + i, tags: ["a", "b\n", "ü" + i], price: i * 1.25, ok: i % 2 === 0, none: null, at: { x: i, y: -i } });
}
function run() {
    let sum = 0;
    for (let i = 0; i < 5; i++) {
        const text = JSON.stringify(data);
        const copy = JSON.parse(text);
        sum += text.length + copy.items[i].at.x + copy.items.length;
    }
    return sum;
}
