// Instances of functions and classes, with and without a parent.
function Vector(x, y) { this.x = x; this.y = y; }
Vector.prototype.plus = function (other) { return new Vector(this.x + other.x, this.y + other.y); };
class Item { constructor(id) { this.id = id; this.next = null; this.flags = 0; } }
class Leaf extends Item { constructor(id) { super(id); this.text = "leaf"; } }
function run() {
    let sum = new Vector(0, 0), last = null, count = 0;
    for (let i = 0; i < 40000; i++) {
        sum = sum.plus(new Vector(i & 3, 1));
        const item = i % 4 ? new Item(i) : new Leaf(i);
        item.next = last;
        last = i % 50 ? item : null;
        if (item instanceof Leaf) count++;
    }
    return sum.x + sum.y + count;
}
