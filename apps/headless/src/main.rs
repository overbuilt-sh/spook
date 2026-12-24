//! `spook-headless <address or file> <output.png> [width] [height] [scale] [step]...`
//!
//! Steps happen in order once the page has loaded: `click=x,y`, `type=text`,
//! `key=name`, `scroll=pixels`, `run=script`, `scheme=dark`, `wait=seconds` and
//! `print=output.pdf`.
//!
//! Nothing is kept, unless `SPOOK_PROFILE` names a directory for cookies, stored
//! data and the cache, so that visits after the first one can be measured.

use spook_engine::{Key, Modifiers, Page, parse_address};
use std::error::Error;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::time::{Duration, Instant};

/// The one of the system keeps most of what a closed page had. This one is also
/// faster, and gives memory back by itself, from a thread of its own.
#[cfg(target_os = "linux")]
#[global_allocator]
static ALLOCATOR: tikv_jemallocator::Jemalloc = tikv_jemallocator::Jemalloc;

/// Pages with deep trees need more than the main thread has.
const STACK: usize = 256 << 20;

fn main() -> Result<(), Box<dyn Error>> {
    let work = || run().map_err(|error| error.to_string());
    let thread = std::thread::Builder::new().name("page".into()).stack_size(STACK).spawn(work)?;
    match thread.join() {
        Ok(result) => Ok(result?),
        // The thread told about it already.
        Err(_) => std::process::exit(101),
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    #[cfg(feature = "replay")]
    if let Some(path) = std::env::var_os("SPOOK_TRUST_ONLY") {
        spook_engine::trust_only(&std::fs::read(path)?, Vec::new());
    }
    let (steps, args): (Vec<String>, Vec<String>) = std::env::args().skip(1).partition(|arg| {
        ["click=", "type=", "key=", "scroll=", "run=", "wait=", "scheme=", "print="]
            .iter()
            .any(|step| arg.starts_with(step))
    });
    let [address, output, sizes @ ..] = args.as_slice() else {
        return Err("usage: spook-headless <address or file> <output.png> [width] [height] [scale]".into());
    };
    let size = |index: usize, default: f32| sizes.get(index).map_or(Ok(default), |s| s.parse());
    let (width, height, scale) = (size(0, 1024.0)?, size(1, 768.0)?, size(2, 2.0)?);
    let url = parse_address(address).ok_or("that is not an address or a file")?;

    let mut page = match std::env::var_os("SPOOK_PROFILE").filter(|path| !path.is_empty()) {
        Some(path) => Page::with_profile(width, height, Path::new(&path))?,
        None => Page::new(width, height),
    };
    page.set_scale(scale);
    let start = Instant::now();
    page.navigate(url);
    page.wait();
    let loaded = start.elapsed();
    for step in steps {
        take(&mut page, &step)?;
        page.wait();
    }
    for message in page.messages() {
        eprintln!("{}: {}", message.level, message.text);
    }

    let (w, h) = ((width * scale) as u32, (height * scale) as u32);
    let mut pixels = vec![0; w as usize * h as usize * 4];
    let start = Instant::now();
    if !page.render(&mut pixels, w, h, scale) {
        return Err("invalid size".into());
    }
    eprintln!("{} — loaded in {loaded:.1?}, drawn in {:.1?}", page.title(), start.elapsed());

    let mut encoder = png::Encoder::new(BufWriter::new(File::create(output)?), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

fn take(page: &mut Page, step: &str) -> Result<(), Box<dyn Error>> {
    let (kind, value) = step.split_once('=').unwrap_or((step, ""));
    let press = |page: &mut Page, key: String| {
        let key = Key { key, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
    };
    match kind {
        "click" => {
            let (x, y) = value.split_once(',').ok_or("a click needs x and y")?;
            let (x, y) = (x.parse()?, y.parse()?);
            page.mouse_moved(x, y, Modifiers::default());
            page.click(x, y);
        }
        "type" => value.chars().for_each(|c| press(page, c.to_string())),
        "key" => press(page, value.to_owned()),
        "scheme" => page.set_prefers_dark(value == "dark"),
        "wait" => page.run_until(Duration::from_secs_f64(value.parse()?), &mut |_| false),
        "print" => {
            let start = Instant::now();
            let sheets = page.print([816.0, 1056.0]);
            let printed = start.elapsed();
            let mut writer = spook_pdf::Writer::new(page.rasterizer(), page.title());
            sheets.iter().for_each(|sheet| writer.add(sheet.size, &sheet.list));
            let file = writer.finish()?;
            eprintln!(
                "{} pages in {printed:.1?}, written in {:.1?}, {} bytes",
                sheets.len(),
                start.elapsed() - printed,
                file.len()
            );
            std::fs::write(value, file)?;
        }
        "scroll" => _ = page.scroll_by(value.parse()?),
        _ => match page.evaluate(value) {
            Ok(result) => eprintln!("{result}"),
            Err(error) => eprintln!("error: {error}"),
        },
    }
    Ok(())
}
