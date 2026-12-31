// Asking objects what they have, as code that compares, merges and walks them does.
const make = i => i & 1 ? { id: i, name: "n", type: "a", props: null } : { type: "b", id: i, children: 1, key: null, ref: null };
const list = Array.from({ length: 200 }, (_, i) => make(i));
const keys = Object.keys(make(2)), wanted = ["chil", "dren"].join(""), other = ["n", "ame"].join("");
list[0][wanted] = list[1][other] = 1;
const has = Object.prototype.hasOwnProperty;
function same(a, b) {
    let count = 0;
    for (const key in a) if (has.call(b, key) && a[key] === b[key]) count++;
    return count;
}
function run() {
    let n = 0;
    for (let round = 0; round < 20; round++) {
        for (let i = 2; i < list.length; i++) n += same(list[i], list[i - 1]) + same(list[i], list[i - 2]);
    }
    // Names of properties against text that was made elsewhere.
    for (let i = 0; i < 10000; i++) for (const key of keys) n += key === wanted ? 1 : key === other ? 2 : 0;
    return n;
}
