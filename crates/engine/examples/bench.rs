//! `cargo run --release -p spook-engine --example bench`
//!
//! Times each stage on a fixed, generated page and prints the median and the
//! fastest run. No network, and no dependencies. Then come changes by a script
//! that asks about the result each time, and the mouse over pages.
//!
//! Files given as arguments are pages to time as well.

use spook_engine::{Modifiers, Page, timing};
use std::fmt::Write;
use std::time::{Duration, Instant};

const RUNS: usize = 30;
const SIZE: (u32, u32) = (1280, 800);

fn article(sections: usize) -> String {
    let mut html = String::from(
        "<!DOCTYPE html><title>Benchmark</title><style>body{font:16px/1.5 sans-serif;max-width:720px;\
         margin:0 auto}.card{border:1px solid #ddd;border-radius:8px;padding:16px;margin:16px 0}\
         .card > p:first-child{margin-top:0}.tag{display:inline-block;padding:2px 8px;background:#eef}\
         ul li:nth-child(odd) a{color:teal}</style>",
    );
    for i in 0..sections {
        let _ = write!(
            html,
            "<section class=card id=s{i}><h2>Section {i}</h2><p>The quick brown fox jumps over the lazy dog, \
             then <b>rests</b> for <i>{i}</i> minutes before <a href='#s{i}'>doing it again</a>. Nothing here is \
             remarkable, which makes it a fair picture of most text on most pages.</p>\
             <p><span class=tag>alpha</span> <span class=tag>beta {i}</span></p>\
             <ul><li><a href=#>First</a><li><a href=#>Second</a><li>Third &amp; last</ul></section>",
        );
    }
    html
}

fn time(name: &str, mut run: impl FnMut() -> Duration) {
    let mut times: Vec<Duration> = (0..RUNS).map(|_| run()).collect();
    times.sort();
    println!("{name:<28} median {:>9.2?}   fastest {:>9.2?}", times[RUNS / 2], times[0]);
}

/// What a script does over and over, and what it is called.
const CHANGES: [(&str, &str); 11] = [
    ("read a box", "n += e.offsetWidth"),
    ("color, read color", "e.style.color = i % 2 ? 'red' : 'blue'; n += getComputedStyle(e).color.length"),
    ("class, read color", "e.className = i % 2 ? 'on' : 'off'; n += getComputedStyle(e).color.length"),
    ("color, read a box", "e.style.color = i % 2 ? 'red' : 'blue'; n += e.offsetWidth"),
    ("width, read a box", "e.style.width = 50 + i % 50 + 'px'; n += e.offsetWidth"),
    ("text, read a box", "e.firstChild.data = 'text ' + i; n += e.offsetWidth"),
    (
        "add a box, read it",
        "e = d.createElement('p'); e.textContent = 'new'; list.append(e); n += e.offsetHeight; e.remove()",
    ),
    ("hidden, read a box", "e.dataset.k = i; list.setAttribute('aria-label', i); n += e.offsetWidth"),
    (
        "a style sheet, read a box",
        "const s = d.createElement('style'); s.textContent = '.new' + i + ' { width: 1px }'; d.head.append(s);
         n += e.offsetWidth; s.remove()",
    ),
    ("a rule, read a box", "d.styleSheets[0].insertRule('.new' + i + ' { width: 1px }'); n += e.offsetWidth"),
    ("class of the body", "d.body.className = i % 2 ? 'on' : 'off'; n += e.offsetWidth"),
];

fn changes(first: &Page) {
    println!("\n{:<28} {:>10} {:>10} {:>10}", "elements", 100, 1000, 10_000);
    let mut pages = [100, 1000, 10_000].map(|count| {
        let mut html = String::from(
            "<!DOCTYPE html><style>p { margin: 0 } .on { color: teal } .off b { color: red } p:first-child { top: 0 }
             .list > p { padding: 1px } .on .list p { color: navy }</style><div class=list id=list>",
        );
        for i in 0..count / 2 {
            let _ = write!(html, "<p id=p{i}>text {i} and <b>more</b> of it</p>");
        }
        html += "</div><script></script>";
        let mut page = first.sibling();
        page.load_html(&html, None);
        page.wait();
        page
    });
    for (name, change) in CHANGES {
        let times = pages.each_mut().map(|page| {
            // A few milliseconds are enough for the fast ones.
            let source = format!(
                "(() => {{ const d = document, list = d.getElementById('list'); let n = 0, i = 0;
                 let e = list.children[list.children.length >> 1]; const middle = e; n += e.offsetWidth;
                 const start = performance.now();
                 while (performance.now() - start < 300 && i < 3000) {{ e = middle; {change}; i++ }}
                 return String((performance.now() - start) / i) }})()"
            );
            let result = page.evaluate(&source).expect("the script runs");
            result.parse::<f64>().expect("a number")
        });
        println!("{name:<28} {:>7.3} ms {:>7.3} ms {:>7.3} ms", times[0], times[1], times[2]);
    }
}

/// What a script does in each frame to one element of a long page.
const MOVES: [(&str, &str); 5] = [
    ("nothing", ""),
    ("transform", "e.style.transform = `translate(${i % 40}px, ${i % 7}px) rotate(${i % 30}deg)`"),
    ("opacity", "e.style.opacity = 0.2 + i % 50 / 100"),
    ("filter: blur()", "e.style.filter = `blur(${1 + i % 5}px)`"),
    ("transform, read its box", "e.style.transform = `translateX(${i % 40}px)`; e.getBoundingClientRect().x"),
];

/// Times the stages of frames in which something moves, and drawing what
/// changed since the last one.
fn moves(first: &Page, pixels: &mut [u8]) {
    println!(
        "\n{:<28} {:>9} {:>9} {:>9} {:>9} {:>9}",
        "frames, ms", "script", "style", "layout", "list", "draw"
    );
    let (width, height) = SIZE;
    for (name, change) in MOVES {
        let mut page = first.sibling();
        page.load_html(&(article(1000) + "<script></script>"), None);
        page.wait();
        page.evaluate("globalThis.e = document.getElementById('s1'); globalThis.i = 0").expect("a script");
        let mut rasterizer = page.rasterizer();
        let mut old = page.scene(1.0);
        rasterizer.draw(&old, pixels, width, height, 1.0);
        let mut draw = Duration::ZERO;
        for frame in 0..RUNS + 5 {
            // The first ones find out what moves.
            if frame == 5 {
                timing::take();
                draw = Duration::ZERO;
            }
            page.evaluate(&format!("i++; {change}; 0")).expect("the script runs");
            let scene = page.scene(1.0);
            let start = Instant::now();
            rasterizer.redraw(&old, &scene, pixels, width, height, 1.0);
            draw += start.elapsed();
            old = scene;
        }
        let [script, style, layout, list, _] = timing::take().spent;
        let times = [script, style, layout, list, draw].map(|all| all.as_secs_f64() * 1000.0 / RUNS as f64);
        let times: String = times.iter().map(|time| format!(" {time:>9.3}")).collect();
        println!("{name:<28}{times}");
    }
}

/// Whose text changes with each letter, on a page with many rows.
const LETTERS: [(&str, &str); 4] = [
    ("nothing", ""),
    ("a placeholder", "field.placeholder = 'a'.repeat(i % 30)"),
    ("a value", "field.value = 'a'.repeat(i % 30)"),
    ("text in a box of fixed size", "fixed.firstChild.data = 'a'.repeat(1 + i % 30)"),
];

/// Times the stages of frames in which one text changes. "all" has the script,
/// and what no stage counts.
fn letters(first: &Page, pixels: &mut [u8]) {
    println!(
        "\n{:<28} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}",
        "letters, 5000 rows, ms", "script", "style", "layout", "list", "draw", "all"
    );
    let (width, height) = SIZE;
    let mut html = String::from(
        "<!doctype html><input id=field style='width: 300px'><div id=fixed style='width: 300px; height: 20px; overflow: hidden'>a</div><table>",
    );
    for i in 0..5000 {
        let _ = write!(html, "<tr><td>{i}<td><a href=x>name {i}</a><td>some words for row {i}");
    }
    html += "</table><script></script>";
    for (name, change) in LETTERS {
        let mut page = first.sibling();
        page.load_html(&html, None);
        page.wait();
        page.evaluate("globalThis.i = 0").expect("a script");
        let mut rasterizer = page.rasterizer();
        let mut old = page.scene(1.0);
        rasterizer.draw(&old, pixels, width, height, 1.0);
        let (mut draw, mut all) = (Duration::ZERO, Duration::ZERO);
        for frame in 0..RUNS + 5 {
            if frame == 5 {
                timing::take();
                (draw, all) = (Duration::ZERO, Duration::ZERO);
            }
            let begin = Instant::now();
            page.evaluate(&format!("i++; {change}; 0")).expect("the script runs");
            let scene = page.scene(1.0);
            let start = Instant::now();
            rasterizer.redraw(&old, &scene, pixels, width, height, 1.0);
            draw += start.elapsed();
            all += begin.elapsed();
            old = scene;
        }
        let [script, style, layout, list, _] = timing::take().spent;
        let times =
            [script, style, layout, list, draw, all].map(|all| all.as_secs_f64() * 1000.0 / RUNS as f64);
        let times: String = times.iter().map(|time| format!(" {time:>9.3}")).collect();
        println!("{name:<28}{times}");
    }
}

/// Moves the mouse down a page and draws it whenever that changes something.
fn hover(page: &mut Page, pixels: &mut [u8]) {
    let mut at = 0;
    time("move the mouse", || {
        at = (at + 37) % SIZE.1;
        let start = Instant::now();
        page.mouse_moved(400.0, at as f32, Modifiers::default());
        page.content_height();
        start.elapsed()
    });
    time("the same, and draw", || {
        at = (at + 37) % SIZE.1;
        let start = Instant::now();
        page.mouse_moved(400.0, at as f32, Modifiers::default());
        page.render(pixels, SIZE.0, SIZE.1, 1.0);
        start.elapsed()
    });
}

fn main() {
    let start = Instant::now();
    let first = Page::new(SIZE.0 as f32, SIZE.1 as f32);
    println!("{:<28} {:?}", "find system fonts", start.elapsed());

    let mut pixels = vec![0; (SIZE.0 * SIZE.1 * 4) as usize];
    if std::env::args().any(|arg| arg == "letters") {
        return letters(&first, &mut pixels);
    }
    for sections in [20, 1000] {
        let html = article(sections);
        println!("\n{sections} sections, {} KB", html.len() / 1024);
        let mut page = first.sibling();
        time("parse", || {
            let start = Instant::now();
            page.load_html(&html, None);
            start.elapsed()
        });
        let mut width = SIZE.0 as f32;
        time("style, layout, display list", || {
            // Any change of size discards the previous layout.
            width = if width == SIZE.0 as f32 { width - 1.0 } else { SIZE.0 as f32 };
            let start = Instant::now();
            page.resize(width, SIZE.1 as f32);
            page.content_height();
            start.elapsed()
        });
        page.scroll_to(300.0);
        time("draw a 1280x800 frame", || {
            let start = Instant::now();
            assert!(page.render(&mut pixels, SIZE.0, SIZE.1, 1.0));
            start.elapsed()
        });
        hover(&mut page, &mut pixels);
    }
    moves(&first, &mut pixels);
    changes(&first);
    for path in std::env::args().skip(1) {
        let Ok(html) = std::fs::read_to_string(&path) else { continue };
        println!("\n{path}, {} KB", html.len() / 1024);
        let mut page = first.sibling();
        let mut parse = Duration::ZERO;
        time("load, style and layout", || {
            let start = Instant::now();
            page.load_html(&html, None);
            parse = start.elapsed();
            page.content_height();
            start.elapsed()
        });
        println!("{:<28} {parse:.2?}", "of that, parsing");
        hover(&mut page, &mut pixels);
    }
}
