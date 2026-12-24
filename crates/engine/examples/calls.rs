//! `calls page.html 'name of a case' count` runs one case of
//! `benchmarks/calls/calls.html` that often, for profilers and to count
//! instructions. Without a name it measures all of them.

use spook_engine::Page;
use std::time::{Duration, Instant};

fn main() {
    let mut arguments = std::env::args().skip(1);
    let path = arguments.next().expect("the path of calls.html");
    let html = std::fs::read_to_string(path).expect("a page");
    let mut page = Page::new(1280.0, 800.0);
    page.load_html(&html, None);
    page.wait();
    page.content_height();
    if let (Some(name), Some(count)) = (arguments.next(), arguments.next()) {
        page.evaluate(&format!("reset(); run({name:?}, {count})")).expect("the case runs");
        return;
    }
    page.evaluate("void measure()").expect("the page measures");
    let start = Instant::now();
    while page.title() != "done" && start.elapsed() < Duration::from_secs(600) {
        page.wait();
    }
    println!("{}", page.evaluate("document.getElementById('results').textContent").expect("results"));
}
