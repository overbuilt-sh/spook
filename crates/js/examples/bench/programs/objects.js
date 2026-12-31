// Objects copied, merged and listed, as pages do with state and options.
function run() {
    let sum = 0;
    for (let i = 0; i < 6000; i++) {
        const state = { id: i, title: "item", done: false, order: i & 7, parent: null };
        const next = Object.assign({}, state, { done: true, order: 1 });
        const { id, title, ...rest } = next;
        sum += id + title.length + Object.keys(rest).length;
        for (const [key, value] of Object.entries(next)) if (value === true) sum += key.length;
        for (const value of Object.values(rest)) if (value === 1) sum++;
        const target = { id: 0, done: 0 };
        for (const key in state) if (Object.prototype.hasOwnProperty.call(target, key)) target[key] = state[key];
        sum += target.id;
    }
    return sum;
}
