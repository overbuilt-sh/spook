//! `cargo run --release -p spook-engine --example bench`
//!
//! Times each stage on a fixed, generated page and prints the median and the
//! fastest run. No network, and no dependencies.

use spook_engine::Page;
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

fn main() {
    let start = Instant::now();
    let first = Page::new(SIZE.0 as f32, SIZE.1 as f32);
    println!("{:<28} {:?}", "find system fonts", start.elapsed());

    let mut pixels = vec![0; (SIZE.0 * SIZE.1 * 4) as usize];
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
    }
}
