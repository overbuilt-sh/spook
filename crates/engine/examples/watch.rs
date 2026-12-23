//! `cargo run --release -p spook-engine --example watch -- <address> [seconds]`
//!
//! Shows a page as a browser window would, drawing whenever something changed,
//! and prints how busy that keeps this thread.

use spook_engine::{Page, parse_address};
use std::error::Error;
use std::time::{Duration, Instant};

const SIZE: (u32, u32) = (1280, 800);
const SCALE: u32 = 2;

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args().skip(1);
    let url = args.next().as_deref().and_then(parse_address).ok_or("an address is needed")?;
    let seconds = args.next().map_or(Ok(5.0), |seconds| seconds.parse())?;
    let mut page = Page::new(SIZE.0 as f32, SIZE.1 as f32);
    page.set_scale(SCALE as f32);
    let mut pixels = vec![0; (SIZE.0 * SIZE.1 * SCALE * SCALE * 4) as usize];
    let start = Instant::now();
    page.navigate(url);
    page.wait();
    println!("loaded and at rest, or animated for a while: {:.2?}", start.elapsed());

    let mut frames = Vec::new();
    let mut polls = Vec::new();
    let mut last = Instant::now();
    page.run_until(Duration::from_secs_f64(seconds), &mut |page| {
        // Each poll ends right before this.
        polls.push(last.elapsed());
        if page.needs_drawing() {
            let start = Instant::now();
            page.render(&mut pixels, SIZE.0 * SCALE, SIZE.1 * SCALE, SCALE as f32);
            frames.push(start.elapsed());
        }
        last = Instant::now();
        false
    });
    frames.sort();
    println!("{} polls, {} frames in {seconds} s", polls.len(), frames.len());
    if let (Some(middle), Some(slowest)) = (frames.get(frames.len() / 2), frames.last()) {
        println!("drawing: median {middle:.2?}, slowest {slowest:.2?}");
    }
    Ok(())
}
