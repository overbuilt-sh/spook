// Options behind proxies that look through several objects, and state that is watched.
const defaults = { color: "black", width: 1, font: { size: 12, family: "serif" }, padding: 4 };
function resolve(scopes) {
    return new Proxy({}, {
        get(target, name) {
            if (name in target) return target[name];
            for (const scope of scopes) if (scope[name] !== undefined) return (target[name] = scope[name]);
        },
        has(target, name) { return scopes.some(scope => name in scope); },
        set(target, name, value) { target[name] = value; return true; },
    });
}
function run() {
    let sum = 0;
    for (let i = 0; i < 500; i++) {
        const options = resolve([{ width: i }, { padding: 2, title: "t" }, defaults]);
        for (let k = 0; k < 10; k++) {
            sum += options.width + options.padding + options.font.size + options.color.length;
            if ("title" in options && !options.missing) sum++;
            options.count = k;
        }
    }
    return sum;
}
