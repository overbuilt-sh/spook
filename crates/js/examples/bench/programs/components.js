// What a library for user interfaces does: makes trees of plain objects, compares them, keeps effects.
const hasOwn = Object.prototype.hasOwnProperty;
function h(type, config, ...children) {
    const props = {};
    let key = null;
    if (config != null) {
        if (config.key !== undefined) key = "" + config.key;
        for (const name in config) if (hasOwn.call(config, name) && name !== "key") props[name] = config[name];
    }
    props.children = children.length === 1 ? children[0] : children;
    return { $$typeof: 1, type, key, props, owner: null };
}
function Row({ item, selected, onSelect }) {
    return h("li", { className: selected ? "row on" : "row", onClick: () => onSelect(item.id) },
        h("a", { href: "#" + item.id, title: item.label }, item.label), h("span", null, item.count, " times"));
}
function List({ items, selected }) {
    const onSelect = id => id;
    return h("ul", { style: { margin: 0, padding: 4 } }, items.map(item => h(Row, { key: item.id, item, selected: item.id === selected, onSelect })));
}
function Fiber(type, props, parent) {
    this.type = type; this.props = props; this.parent = parent; this.child = null; this.sibling = null;
    this.alternate = null; this.flags = 0; this.lanes = 0; this.updates = null; this.text = null; this.key = null;
}
let effects = 0;
function same(a, b) {
    if (a === b) return true;
    const keys = Object.keys(a);
    if (keys.length !== Object.keys(b).length) return false;
    for (let i = 0; i < keys.length; i++) if (!hasOwn.call(b, keys[i]) || !Object.is(a[keys[i]], b[keys[i]])) return false;
    return true;
}
function reconcile(parent, old, element) {
    if (typeof element === "string" || typeof element === "number") {
        const text = new Fiber(null, null, parent);
        text.text = "" + element;
        if (!old || old.text !== text.text) { text.flags |= 2; effects++; }
        return text;
    }
    const fiber = new Fiber(element.type, element.props, parent);
    fiber.key = element.key;
    if (old && old.type === element.type) { fiber.alternate = old; if (!same(old.props, element.props)) { fiber.flags |= 4; effects++; } }
    else effects++;
    const children = typeof element.type === "function" ? [element.type(element.props)] : [].concat(element.props.children);
    let previous = null, before = old ? old.child : null;
    for (let i = 0; i < children.length; i++) {
        if (children[i] == null) continue;
        const next = reconcile(fiber, before, children[i]);
        if (previous === null) fiber.child = next; else previous.sibling = next;
        previous = next;
        before = before && before.sibling;
    }
    if (old) old.alternate = null;
    return fiber;
}
function run() {
    let root = null;
    effects = 0;
    const items = Array.from({ length: 300 }, (_, i) => ({ id: i, label: "Label " + i, count: i % 9 }));
    for (let i = 0; i < 5; i++) root = reconcile(null, root, h(List, { items, selected: i * 7 }));
    return effects;
}
