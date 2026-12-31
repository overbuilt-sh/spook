// Decisions by properties that are there or not, and by comparing values.
const nodes = Array.from({ length: 1000 }, (_, i) => ({
    kind: ["text", "element", "list"][i % 3], next: i % 5 ? { id: i } : null, name: i % 7 ? "n" + i : "",
    count: i, hidden: i % 11 === 0, parent: undefined,
}));
function visit(node, limit) {
    let score = 0;
    if (node.next) score += 1;
    if (!node.name) score += 2;
    if (node.hidden && !node.parent) score += 4;
    if (node.parent) return -1;
    if (node.kind === "text") score += 8;
    else if (node.kind !== "element") score += 16;
    if (node.next === null) score += 32;
    if (node.count === limit) score += 64;
    if (node.count < limit) score += 128;
    while (node.hidden && score < 300) score += 100;
    return score;
}
function run() {
    let sum = 0;
    for (let round = 0; round < 60; round++) for (let i = 0; i < nodes.length; i++) sum += visit(nodes[i], round * 10);
    return sum;
}
