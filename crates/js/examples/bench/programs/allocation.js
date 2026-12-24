// Many small objects, most of which are garbage at once, and a tree that stays.
function tree(depth) { return depth ? { left: tree(depth - 1), right: tree(depth - 1), depth } : { left: null, right: null, depth }; }
function count(node) { return node.left ? 1 + count(node.left) + count(node.right) : 1; }
const kept = tree(16);
function run() {
    let sum = 0;
    for (let i = 0; i < 100000; i++) { const p = { x: i, y: [i, i + 1], z: "s" + (i & 15) }; sum += p.y[1] + p.x; }
    for (let i = 0; i < 4; i++) sum += count(tree(13));
    return sum + kept.depth;
}
