// Small objects made by literals: results, points, options and nodes of trees.
const point = (x, y) => ({ x, y });
const box = (a, b) => ({ left: a.x, top: a.y, right: b.x, bottom: b.y, width: b.x - a.x, height: b.y - a.y });
const node = (type, key, props) => ({ kind: 1, type, key, ref: null, props, owner: null, store: { valid: true } });
function run() {
    let sum = 0;
    for (let i = 0; i < 30000; i++) {
        const area = box(point(i, 1), point(i + 3, 5));
        const made = node("li", i, { id: i, name: "row", on: () => i, style: { width: area.width } });
        sum += area.width * area.height + made.props.id + made.props.style.width;
    }
    return sum;
}
