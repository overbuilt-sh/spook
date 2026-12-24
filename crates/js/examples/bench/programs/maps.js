// Map, Set, WeakMap and objects used as dictionaries.
const keys = Array.from({ length: 1000 }, (_, i) => "key" + i);
const objects = keys.map(name => ({ name }));
function run() {
    const map = new Map(), set = new Set(), weak = new WeakMap(), record = {};
    let sum = 0;
    for (let round = 0; round < 10; round++) {
        for (let i = 0; i < keys.length; i++) {
            map.set(keys[i], (map.get(keys[i]) || 0) + i);
            record[keys[i]] = (record[keys[i]] || 0) + i;
            if (!set.has(i)) set.add(i);
            weak.set(objects[i], round);
            sum += weak.get(objects[i]);
        }
    }
    for (const [key, value] of map) sum += value + key.length;
    set.forEach(n => { sum += n; });
    for (const key in record) sum += record[key];
    for (const key of Object.keys(record)) if (record.hasOwnProperty(key)) sum++;
    for (let i = 0; i < 1000; i += 2) { map.delete(keys[i]); delete record[keys[i]]; }
    return sum + map.size + Object.entries(record).length;
}
