// Code that sees objects of very many shapes, like the parts of a large application.
const names = Array.from({ length: 12 }, (_, i) => "field" + i);
const objects = Array.from({ length: 240 }, (_, i) => {
    const object = { kind: i };
    for (let j = 0; j < names.length; j++) object[names[(i * 5 + j * 7) % 12] + (j < 4 ? "" : (i % 20))] = j;
    object.a = i; object.b = 1; object.c = 2; object.d = 3; object.e = 4; object.f = 5; object.g = 6; object.h = 7;
    return object;
});
const read = o => o.a + o.b + o.c + o.d + o.e + o.f + o.g + o.h;
function run() {
    let n = 0;
    for (let round = 0; round < 100; round++) for (const object of objects) n += read(object);
    return n;
}
