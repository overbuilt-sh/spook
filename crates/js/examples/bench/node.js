// Times the programs in `programs` in Node, like `main.rs` does in our engine.
const fs = require("fs"), path = require("path"), vm = require("vm");
const programs = path.join(__dirname, "programs"), filters = process.argv.slice(2);
async function main() {
    for (const file of fs.readdirSync(programs).sort()) {
        const name = file.slice(0, -3);
        if (filters.length && !filters.some(filter => name.includes(filter))) continue;
        const context = vm.createContext({});
        vm.runInContext(fs.readFileSync(path.join(programs, file), "utf8"), context);
        const script = new vm.Script("run()");
        const times = [], started = performance.now();
        let result;
        while (times.length < 5 || performance.now() - started < 2000) {
            const start = performance.now();
            result = script.runInContext(context);
            // Everything that waits for a promise runs before this.
            await new Promise(setImmediate);
            times.push(performance.now() - start);
        }
        times.sort((a, b) => a - b);
        console.log(name.padEnd(12), times[0].toFixed(2).padStart(9), times[times.length >> 1].toFixed(2).padStart(9), " ", result);
    }
}
main();
