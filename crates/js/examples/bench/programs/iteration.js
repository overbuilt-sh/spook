// Newer syntax: destructuring, spreading, for-of, defaults, templates.
const people = Array.from({ length: 200 }, (_, i) => ({ id: i, name: "n" + i, address: { city: "c" + (i % 5), zip: i } }));
function pick({ id, name = "none", address: { city } }, ...rest) { return id + name.length + city.length + rest.length; }
function run() {
    let sum = 0;
    for (let round = 0; round < 50; round++) {
        for (const person of people) {
            const copy = { ...person, extra: round };
            sum += pick(copy, 1, 2);
            const [a, b, ...more] = [round, copy.id, 1, 2];
            sum += Math.max(...more, a, b);
        }
        for (const [index, { id }] of people.entries()) sum += index - id;
        sum += Object.assign({}, people[round], { round }).round;
    }
    return sum;
}
