// A large script of which little runs, like the bundles of most pages.
const parts = [];
for (let i = 0; i < 1500; i++) {
    parts.push(`${i}: (e, t, r) => { "use strict"; r.d(t, { a: () => o${i}, b: () => s }); var n = r(${i + 1});
        function o${i}(e, t) { if (!e || typeof e !== "object") return null; let r = [], a = 0;
            for (let n = 0; n < e.length; n++) { const { id: o, name: i = "x" } = e[n]; o > a && (a = o, r.push({ id: o, name: i, "data-x": \`\${i}-\${n}\` })); }
            return r.map(e => ({ ...e, seen: t?.has(e.id) ?? !1 })).filter(Boolean); }
        class s extends n.Component { state = { open: !1 }; #x = 1;
            render() { const { open: e } = this.state; return n.jsx("div", { className: /^(a|b)+$/.test(this.props.c) ? "on" : "off", onClick: () => this.setState({ open: !e }), children: e ? this.props.children : null }); }
            componentDidMount() { try { this.#x++; window.addEventListener("resize", this.f, { passive: !0 }); } catch (e) { console.error("failed", e); } finally { this.done = !0; } } } }`);
}
const bundle = "var modules = {" + parts.join(",\n") + "}; Object.keys(modules).length";
let runs = 0;
// Engines remember what they evaluated, so the text changes.
function run() { return (0, eval)(bundle + `/* ${runs++} */`); }
