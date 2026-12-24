//! Times the programs in `programs`, each the best of many runs, in milliseconds.
//!
//! `cargo run --release -p spook-js --example bench -- [part of a name...]`
//!
//! `node --jitless crates/js/examples/bench/node.js` does the same in Node, whose interpreter
//! is the fair comparison. Take both on a machine that does nothing else.

use std::path::Path;
use std::time::{Duration, Instant};

use spook_js::{Limits, NoHooks, Vm};

fn main() {
    let filters: Vec<String> = std::env::args().skip(1).collect();
    let programs = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/bench/programs");
    let mut paths: Vec<_> =
        std::fs::read_dir(programs).expect("programs").flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if !filters.is_empty() && !filters.iter().any(|filter| name.contains(filter.as_str())) {
            continue;
        }
        let source = std::fs::read_to_string(&path).expect("a program");
        let mut vm = Vm::new(Box::new(NoHooks), Limits::default());
        let mut run = |source: &str| {
            let value = vm.run_script(source, &name).expect("programs do not throw");
            assert!(vm.run_jobs().is_empty());
            vm.describe(value)
        };
        run(&source);
        let mut times = Vec::new();
        let mut result = String::new();
        let started = Instant::now();
        while times.len() < 5 || started.elapsed() < Duration::from_secs(2) {
            let start = Instant::now();
            result = run("run()");
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        times.sort_by(f64::total_cmp);
        println!("{name:<12} {:>9.2} {:>9.2}   {result}", times[0], times[times.len() / 2]);
    }
}
