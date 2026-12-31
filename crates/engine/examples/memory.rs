//! `cargo run --release -p spook-engine --example memory -- <address>... [step]...`
//!
//! Uses pages like the tabs of a browser, without a window, and prints how much
//! memory the process has after each step. The first address is open when the
//! steps begin. Memory that does not come back after the same thing was done
//! many times is a leak.
//!
//! Steps: `again=count` closes the page and opens it in a new tab, `reload=count`
//! does that in the same tab, `visit=count` goes to the addresses in turn,
//! `back=count` goes back and forward again, `tabs=count` opens that many and
//! closes them, `rounds=count` opens each address in a tab of its own and closes
//! it, that many times, `apart=count` does so with cookies, answers and stored
//! data for each tab alone, as the tests of the web platform do, `each=milliseconds`
//! opens each address once like that and lets it run for so long at most, `idle=seconds`
//! lets the page run, `tidy=count` does what the browser does while nobody uses
//! it, `hide=1` puts another tab in front of it and `hide=0` ends that,
//! `run=script`, `close`, and `stop`, which ends the process with everything
//! still there, for tools that list what a program did not free.
//!
//! `@file` stands for the addresses in that file, one in each line. What grows with
//! `each` and many of them, but not with `apart` and a few, is kept for each page
//! that is different. If only the memory grows and none of the numbers, compare
//! with `MALLOC_ARENA_MAX=2 MALLOC_TRIM_THRESHOLD_=131072
//! MALLOC_MMAP_THRESHOLD_=131072` around it: without those, the allocator of Linux
//! keeps much of what was freed, above all by threads that are gone. The browser has
//! another one.
//!
//! After each step it also says how many pages, views, documents and decoded
//! pictures there are. Some may still go in other threads by then, but none may
//! be more after each round than after the one before.
//!
//! Only Linux says how much memory a process has. With `SPOOK_TRUST_ONLY`, only
//! that certificate authority is trusted, as in `benchmarks/`.

use spook_engine::{Counts, Page, Url, parse_address};
use std::error::Error;
use std::time::{Duration, Instant};

const SIZE: [u32; 2] = [1280, 800];

fn main() {
    let run = || run().map_err(|error| error.to_string());
    let thread = spook_engine::spawn_for_pages("pages", run);
    match thread.map(|thread| thread.join()) {
        Ok(Ok(Ok(()))) => {}
        error => {
            eprintln!("{error:?}");
            std::process::exit(1);
        }
    }
}

struct Tabs {
    /// Has what the others share, as in the browser.
    first: Page,
    addresses: Vec<Url>,
    start: Instant,
}

fn run() -> Result<(), Box<dyn Error>> {
    if let Some(path) = std::env::var_os("SPOOK_TRUST_ONLY") {
        spook_engine::trust_only(&std::fs::read(path)?, Vec::new());
    }
    let names = [
        "again", "reload", "visit", "back", "tabs", "rounds", "apart", "each", "idle", "tidy", "hide", "run",
        "close", "stop",
    ];
    let (steps, addresses): (Vec<String>, Vec<String>) =
        std::env::args().skip(1).partition(|arg| names.contains(&arg.split('=').next().unwrap_or_default()));
    let mut texts = Vec::new();
    for text in addresses {
        match text.strip_prefix('@') {
            Some(file) => {
                let all = std::fs::read_to_string(file)?;
                texts.extend(all.lines().filter(|line| !line.is_empty()).map(str::to_owned));
            }
            None => texts.push(text),
        }
    }
    let addresses: Option<Vec<Url>> = texts.iter().map(|text| parse_address(text)).collect();
    let addresses = addresses.filter(|all| !all.is_empty()).ok_or("an address is needed")?;
    let first = Page::new(SIZE[0] as f32, SIZE[1] as f32);
    let tabs = Tabs { first, addresses, start: Instant::now() };
    tabs.tell("start", "");
    let mut page = Some(tabs.open(0));
    tabs.tell("open", page.as_ref().map_or("", Page::title));
    for step in &steps {
        let (kind, value) = step.split_once('=').unwrap_or((step, "1"));
        if kind == "run" {
            println!("{:?}", page.as_mut().map(|page| page.evaluate(value)));
            continue;
        }
        let count: usize = value.parse()?;
        match kind {
            "again" => {
                for at in 1..=count {
                    drop(page.take());
                    page = Some(tabs.open(0));
                    tabs.tell_of("again", at, count);
                }
            }
            "tabs" => {
                let all: Vec<Page> = (0..count).map(|at| tabs.open(at)).collect();
                tabs.tell("all tabs", "");
                drop(all);
                tabs.tell("closed them", "");
            }
            "rounds" | "apart" => {
                for at in 1..=count {
                    for address in &tabs.addresses {
                        let mut page =
                            if kind == "apart" { tabs.first.private_sibling() } else { tabs.first.sibling() };
                        page.navigate(address.clone());
                        show(&mut page);
                    }
                    tabs.tell(kind, &at.to_string());
                }
            }
            "each" => {
                let most = Duration::from_millis(count as u64);
                for (at, address) in tabs.addresses.iter().enumerate() {
                    let mut page = tabs.first.private_sibling();
                    page.navigate(address.clone());
                    show(&mut page);
                    page.run_until(most, &mut |page| page.is_at_rest());
                    drop(page);
                    tabs.tell_of("each", at + 1, tabs.addresses.len());
                }
            }
            "idle" => {
                if let Some(page) = &mut page {
                    let end = Instant::now() + Duration::from_secs(count as u64);
                    while Instant::now() < end {
                        page.run_until(Duration::from_secs(1), &mut |_| false);
                        draw(page);
                    }
                }
                tabs.tell("idle", value);
            }
            "tidy" => {
                for _ in 0..count {
                    let Some(page) = &mut page else { continue };
                    let start = Instant::now();
                    page.tidy_up();
                    tabs.tell("tidy", &format!("took {:.0} ms", start.elapsed().as_secs_f64() * 1e3));
                }
            }
            "hide" => page.iter_mut().for_each(|page| page.set_hidden(count > 0)),
            "close" => {
                page = None;
                tabs.tell("close", "");
            }
            "stop" => std::process::exit(0),
            _ => {
                let page = page.as_mut().ok_or("there is no page")?;
                for at in 1..=count {
                    match kind {
                        "reload" => page.reload(),
                        "visit" => page.navigate(tabs.address(at)),
                        _ => {
                            page.go_back();
                            show(page);
                            page.go_forward();
                        }
                    }
                    show(page);
                    tabs.tell_of(kind, at, count);
                }
            }
        }
    }
    Ok(())
}

impl Tabs {
    fn address(&self, at: usize) -> Url {
        self.addresses[at % self.addresses.len()].clone()
    }

    fn open(&self, at: usize) -> Page {
        let mut page = self.first.sibling();
        page.navigate(self.address(at));
        show(&mut page);
        page
    }

    /// Ten times at most.
    fn tell_of(&self, step: &str, at: usize, count: usize) {
        if at.is_multiple_of(count.div_ceil(10)) || at == count {
            self.tell(step, &at.to_string());
        }
    }

    fn tell(&self, step: &str, more: &str) {
        let status = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
        let peak = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let of = |text: &str, name: &str| -> f64 {
            let line = text.lines().find(|line| line.starts_with(name));
            line.and_then(|line| line.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
        };
        let Counts { pages, views, documents, pictures } = Counts::now();
        println!(
            "{:7.1} s {:7.1} MB of its own, {:7.1} resident, {:7.1} at most, {pages} pages, {views} views, \
             {documents} documents, {pictures} pictures  {step} {more}",
            self.start.elapsed().as_secs_f64(),
            of(&status, "Pss_Anon:"),
            of(&peak, "VmRSS:"),
            of(&peak, "VmHWM:"),
        );
    }
}

fn show(page: &mut Page) {
    page.wait();
    draw(page);
}

fn draw(page: &mut Page) {
    let mut pixels = vec![0; SIZE[0] as usize * SIZE[1] as usize * 4];
    page.render(&mut pixels, SIZE[0], SIZE[1], 1.0);
}
