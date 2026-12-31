// Text made of many small pieces, as scripts make markup, names and keys.
function row(id, name, on) { return `<li class="item ${on ? "on" : ""}" data-id="${id}"><b>${name}</b></li>`; }
function run() {
    let markup = "", n = 0;
    for (let i = 0; i < 5000; i++) markup += row(i % 100, "name", i & 1);
    n += markup.charCodeAt(1000);
    for (let i = 0; i < 20000; i++) n += `${i & 7}-${i & 3}`.length + `translate(${i & 63}px, ${i & 31}px)`.charCodeAt(12);
    const parts = [];
    for (let i = 0; i < 20000; i++) parts.push(i & 1 ? "left" : "right");
    for (let i = 0; i < 10; i++) n += parts.join("").length + parts.join(", ").length;
    const numbers = parts.map((_, i) => i * 3);
    return n + numbers.join(" ").length;
}
