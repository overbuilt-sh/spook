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
//! closes them, `idle=seconds` lets the page run, `tidy=count` does what the
//! browser does while nobody uses it, `run=script`, `close`, and
//! `stop`, which ends the process with everything still there, for tools that
//! list what a program did not free.
//!
//! Only Linux says how much memory a process has. With `SPOOK_TRUST_ONLY`, only
//! that certificate authority is trusted, as in `benchmarks/`.

use spook_engine::{Page, Url, parse_address};
use std::alloc::{GlobalAlloc, Layout};
use std::error::Error;
use std::sync::atomic::{AtomicIsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

const SIZE: [u32; 2] = [1280, 900];
/// Pages with deep trees need more than the main thread has.
const STACK: usize = 256 << 20;

/// Bytes that the program has asked for and not freed, if `COUNTS`.
pub static LIVE: AtomicIsize = AtomicIsize::new(0);

/// Counts what is in use, the same way for every allocator.
#[allow(dead_code)]
pub struct Counted<A>(pub A);

#[allow(unsafe_code)]
unsafe impl<A: GlobalAlloc> GlobalAlloc for Counted<A> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Relaxed);
        unsafe { self.0.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        LIVE.fetch_add(layout.size() as isize, Relaxed);
        unsafe { self.0.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size() as isize, Relaxed);
        unsafe { self.0.dealloc(at, layout) }
    }
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        LIVE.fetch_add(size as isize - layout.size() as isize, Relaxed);
        unsafe { self.0.realloc(at, layout, size) }
    }
}

/// Memory of the process in MB, now and at most: the footprint on macOS, which
/// is what Activity Monitor shows, and private memory on Linux.
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn held() -> [f64; 2] {
    let mut info: libc::rusage_info_v4 = unsafe { std::mem::zeroed() };
    let pid = std::process::id() as i32;
    let to = (&raw mut info).cast::<libc::rusage_info_t>();
    assert_eq!(unsafe { libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, to) }, 0);
    [info.ri_phys_footprint, info.ri_lifetime_max_phys_footprint].map(|bytes| bytes as f64 / 1048576.0)
}

#[cfg(target_os = "linux")]
fn held() -> [f64; 2] {
    [("smaps_rollup", "Pss_Anon:"), ("status", "VmHWM:")].map(|(file, name)| {
        let text = std::fs::read_to_string(format!("/proc/self/{file}")).unwrap_or_default();
        let line = text.lines().find(|line| line.starts_with(name));
        line.and_then(|line| line.split_whitespace().nth(1)?.parse::<f64>().ok()).unwrap_or(0.0) / 1024.0
    })
}

pub fn main(relief: fn()) {
    let run = move || run(relief).map_err(|error| error.to_string());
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

fn run(relief: fn()) -> Result<(), Box<dyn Error>> {
    if let Some(path) = std::env::var_os("SPOOK_TRUST_ONLY") {
        spook_engine::trust_only(&std::fs::read(path)?, Vec::new());
    }
    let names = ["again", "reload", "visit", "back", "tabs", "idle", "tidy", "run", "close", "stop", "rest", "relief", "until"];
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
        if kind == "until" {
            let page = page.as_mut().ok_or("there is no page")?;
            let end = Instant::now() + Duration::from_secs(1500);
            let mut result = String::new();
            while Instant::now() < end && matches!(result.as_str(), "" | "undefined" | "null") {
                page.run_until(Duration::from_secs(1), &mut |_| false);
                draw(page);
                result = page.evaluate(value).unwrap_or_else(|error| format!("error: {error}"));
            }
            tabs.tell("until", &result);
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
            // Nothing runs, as in a browser that nobody uses.
            "rest" => {
                std::thread::sleep(Duration::from_secs(count as u64));
                tabs.tell("rest", value);
            }
            "relief" => {
                let start = Instant::now();
                relief();
                tabs.tell("relief", &format!("took {:.1} ms", start.elapsed().as_secs_f64() * 1e3));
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
        let [now, most] = held();
        println!(
            "{:7.1} s {:7.1} MB held {:7.1} in use {:7.1} at most  {step} {more}",
            self.start.elapsed().as_secs_f64(),
            now,
            LIVE.load(Relaxed) as f64 / 1048576.0,
            most,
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
