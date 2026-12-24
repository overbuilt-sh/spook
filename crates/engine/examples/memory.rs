//! `cargo run --release -p spook-engine --example memory -- <address>... [step]...`
//!
//! Uses pages like the tabs of a browser, without a window, and prints how much
//! memory the process has after each step. The first address is open when the
//! steps begin. Memory that does not come back after the same thing was done
//! many times is a leak.
//!
//! Steps: `again=count` closes the page and opens it in a new tab, `reload=count`
//! does that in the same tab, `visit=count` goes to the addresses in turn,
//! `back=count` goes back and forward again, `tabs=count` opens that many, hides
//! and shows them, and closes them, `idle=seconds` lets the page run, `run=script`, `close`, and
//! `stop`, which ends the process with everything still there, for tools that
//! list what a program did not free.
//!
//! Only Linux says how much memory a process has. With `SPOOK_TRUST_ONLY`, only
//! that certificate authority is trusted, as in `benchmarks/`.

use spook_engine::{Page, Url, parse_address};
use std::error::Error;
use std::time::{Duration, Instant};

const SIZE: [u32; 2] = [1280, 800];
/// Pages with deep trees need more than the main thread has.
const STACK: usize = 256 << 20;

/// The one that the browser has. It can be told to give memory back.
#[global_allocator]
static MEMORY: mimalloc::MiMalloc = mimalloc::MiMalloc;

fn main() {
    let run = || run().map_err(|error| error.to_string());
    let thread = std::thread::Builder::new().name("pages".into()).stack_size(STACK).spawn(run);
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
    let names = ["again", "reload", "visit", "back", "tabs", "idle", "run", "close", "stop"];
    let (steps, addresses): (Vec<String>, Vec<String>) =
        std::env::args().skip(1).partition(|arg| names.contains(&arg.split('=').next().unwrap_or_default()));
    let addresses: Option<Vec<Url>> = addresses.iter().map(|text| parse_address(text)).collect();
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
                let mut all: Vec<Page> = (0..count).map(|at| tabs.open(at)).collect();
                tabs.tell("all tabs", "");
                for (name, keeps_drawn) in [("hidden", true), ("hidden for long", false)] {
                    all.iter_mut().for_each(|page| page.drop_unseen(keeps_drawn));
                    tabs.tell(name, "");
                    let time_of = |page: &mut Page| {
                        let start = Instant::now();
                        draw(page);
                        start.elapsed().as_secs_f64() * 1000.0
                    };
                    let times: Vec<f64> = all.iter_mut().map(time_of).collect();
                    let list: Vec<String> = times.iter().map(|time| format!("{time:.0}")).collect();
                    tabs.tell("shown again after", &format!("{} ms", list.join(" ")));
                }
                drop(all);
                tabs.tell("closed them", "");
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
        mimalloc::collect(true);
        let status = std::fs::read_to_string("/proc/self/smaps_rollup").unwrap_or_default();
        let peak = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let of = |text: &str, name: &str| -> f64 {
            let line = text.lines().find(|line| line.starts_with(name));
            line.and_then(|line| line.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
        };
        println!(
            "{:7.1} s {:7.1} MB of its own, {:7.1} at most  {step} {more}",
            self.start.elapsed().as_secs_f64(),
            of(&status, "Pss_Anon:"),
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
