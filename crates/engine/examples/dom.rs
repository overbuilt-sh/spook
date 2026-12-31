//! `cargo run --release -p spook-engine --example dom -- [part of a name...]`
//!
//! Times what scripts do with elements, each the best and the median of many
//! runs, in milliseconds. Nothing is laid out, and only canvases are drawn on.
//!
//! `frames` is another kind: it loads a frame, works in it, draws it and drops
//! it, 200 times, and tells how long the first and the last ten took. The two
//! should be the same.

use spook_engine::Page;
use std::time::{Duration, Instant};

/// What it is called, the markup, what a script does once, and what is timed.
const PROGRAMS: &[(&str, &str, &str, &str)] = &[
    (
        "wrappers",
        "<div id=list></div>",
        // Many elements that scripts know, each with a property, while others come and go.
        "for (let i = 0; i < 20000; i++) { const e = document.createElement('p'); e.at = i; list.append(e) }
         globalThis.kept = [...list.children];",
        "for (let i = 0; i < 200000; i++) { const p = { x: i, y: [i, i + 1] }; sum += p.y[1] - p.x }
         sum += kept[sum % 20000].at",
    ),
    (
        "find",
        "<ul id=list></ul>",
        // Few of many elements, with text between them.
        "list.innerHTML = '<li class=row><div class=view><input class=toggle><label>Text</label> <b>x</b></div></li>'.repeat(1000);
         list.children[500].classList.add('chosen');",
        "for (let i = 0; i < 100; i++) sum += list.querySelectorAll('.chosen').length + list.querySelectorAll('select').length",
    ),
    (
        "circles",
        "<canvas id=board width=800 height=400></canvas>",
        // Points in a chart, and a line through them.
        "globalThis.g = board.getContext('2d')",
        "g.clearRect(0, 0, 800, 400);
         for (let i = 0; i < 5000; i++) { g.beginPath(); g.arc(i % 797, i * 7 % 397, 3, 0, 7); g.fill() }
         g.beginPath(); for (let i = 0; i < 5000; i++) g.lineTo(i / 7, i * 7 % 397); g.fill()",
    ),
    (
        "colors",
        "<canvas id=board width=10 height=10></canvas>",
        "globalThis.g = board.getContext('2d'); globalThis.set = ['rgba(54, 162, 235, 0.5)', '#ff6384', 'rgb(75, 192, 192)']",
        "for (let i = 0; i < 100000; i++) { g.fillStyle = set[i % 3]; g.strokeStyle = set[0]; sum++ }",
    ),
    (
        "classes",
        "<p id=one class='item is-first large'></p>",
        "",
        "for (let i = 0; i < 20000; i++) {
             one.classList.toggle('selected'); one.classList.add('a', 'b'); one.classList.remove('b'); sum += one.classList.length }",
    ),
];

/// How often a frame is loaded and dropped, and how many are compared.
const FRAMES: usize = 200;
const COMPARED: usize = 10;

/// What a frame has, and what the page does in it.
const FRAME: &str = "<!doctype html><style>li { padding: 2px } .done { color: gray } .view > b { width: 20px }</style>
    <ul id=list></ul><script>
    const row = i => `<li id=row${i} class=row><div class=view><input name=toggle><label>Text ${i}</label> <b>x</b></div></li>`;
    function work() {
        let sum = 0;
        for (let round = 0; round < 5; round++) {
            list.innerHTML = Array.from({ length: 200 }, (_, i) => row(i)).join('');
            for (const item of list.children) {
                item.addEventListener('click', () => item.classList.toggle('done'));
                item.data = { round, text: item.textContent };
            }
            for (let i = 0; i < 200; i++) document.getElementById('row' + i).click();
            sum += list.offsetHeight + list.querySelectorAll('.done').length;
        }
        return sum;
    }</script>";

/// Prints the time of the work alone, and of all there is to a frame.
fn frames(first: &Page) {
    let mut page = first.sibling();
    page.load_html("<!DOCTYPE html><body><script></script>", None);
    page.wait();
    let source = FRAME
        .replace('\\', "\\\\")
        .replace('`', "\\`")
        .replace("${", "\\${")
        .replace("</script", "<\\/script");
    page.evaluate(&format!("globalThis.source = `{source}`; 0")).expect("a script");
    let mut times: Vec<[Duration; 2]> = Vec::new();
    for _ in 0..FRAMES {
        let start = Instant::now();
        page.evaluate(
            "globalThis.frame = document.createElement('iframe'); frame.width = 800; frame.height = 600;
             frame.srcdoc = source; document.body.append(frame); 0",
        )
        .expect("a frame");
        page.wait();
        let loaded = Instant::now();
        page.evaluate("frame.contentWindow.work()").expect("the frame works");
        let work = loaded.elapsed();
        page.scene(1.0);
        page.evaluate("frame.remove(); frame = null; 0").expect("the frame goes");
        page.wait();
        times.push([work, start.elapsed()]);
    }
    let mean = |times: &[[Duration; 2]], which: usize| {
        times.iter().map(|time| time[which].as_secs_f64() * 1000.0).sum::<f64>() / times.len() as f64
    };
    for (which, name) in ["frames, work", "frames, all"].iter().enumerate() {
        let (early, late) = (mean(&times[..COMPARED], which), mean(&times[FRAMES - COMPARED..], which));
        println!("{name:<12} {early:>9.2} {late:>9.2}  {:+.1}%", (late / early - 1.0) * 100.0);
    }
}

fn main() {
    let filters: Vec<String> = std::env::args().skip(1).collect();
    let first = Page::new(1280.0, 800.0);
    for &(name, html, before, program) in PROGRAMS {
        if !filters.is_empty() && !filters.iter().any(|filter| name.contains(filter.as_str())) {
            continue;
        }
        let mut page = first.sibling();
        page.load_html(&format!("<!DOCTYPE html>{html}<script></script>"), None);
        page.wait();
        page.evaluate(&format!("{{ {before} }} 0")).expect("a script");
        let source = format!(
            "(() => {{ const run = () => {{ let sum = 0; {program}; return sum }}, times = [];
             const started = performance.now(); let result;
             while (times.length < 5 || performance.now() - started < 1500) {{
                 const start = performance.now(); result = run(); times.push(performance.now() - start) }}
             times.sort((a, b) => a - b);
             return [times[0].toFixed(2).padStart(9), times[times.length >> 1].toFixed(2).padStart(9), ' ', result].join(' ') }})()"
        );
        println!("{name:<12} {}", page.evaluate(&source).expect("the program runs"));
    }
    if filters.is_empty() || filters.iter().any(|filter| "frames".contains(filter.as_str())) {
        frames(&first);
    }
}
