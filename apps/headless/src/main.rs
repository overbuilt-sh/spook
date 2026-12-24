//! `spook-headless <address or file> <output.png> [width] [height] [scale] [step]...`
//!
//! Steps happen in order once the page has loaded: `click=place`,
//! `double=place`, `menu=place`, `move=place`, `drag=place>place`,
//! `wheel=x,y,pixels`, `type=text`, `key=name`, `scroll=pixels`, `run=script`,
//! `scheme=dark`, `wait=seconds`, `picture=output.png` and `print=output.pdf`.
//!
//! A place is `x,y` or a selector, for the middle of what it finds. Names of
//! keys may start with modifiers, as in `Control+Shift+z`.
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

const STEPS: [&str; 14] = [
    "click", "double", "menu", "move", "drag", "wheel", "type", "key", "scroll", "run", "wait", "scheme",
    "picture", "print",
];
/// In how many steps something is dragged, and how long each takes.
const DRAG: (u8, Duration) = (12, Duration::from_millis(16));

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
    let (steps, args): (Vec<String>, Vec<String>) = std::env::args()
        .skip(1)
        .partition(|arg| arg.split_once('=').is_some_and(|(kind, _)| STEPS.contains(&kind)));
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
        take(&mut page, &step, [width, height, scale])?;
        page.wait();
    }
    for message in page.messages() {
        eprintln!("{}: {}", message.level, message.text);
    }

    let drawn = picture(&mut page, output, [width, height, scale])?;
    eprintln!("{} — loaded in {loaded:.1?}, drawn in {drawn:.1?}", page.title());
    Ok(())
}

/// Writes a picture of the page, and returns how long drawing it took.
fn picture(
    page: &mut Page,
    output: &str,
    [width, height, scale]: [f32; 3],
) -> Result<Duration, Box<dyn Error>> {
    let (w, h) = ((width * scale) as u32, (height * scale) as u32);
    let mut pixels = vec![0; w as usize * h as usize * 4];
    let start = Instant::now();
    if !page.render(&mut pixels, w, h, scale) {
        return Err("invalid size".into());
    }
    let drawn = start.elapsed();

    let mut encoder = png::Encoder::new(BufWriter::new(File::create(output)?), w, h);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(drawn)
}

/// Where a step wants the mouse.
fn place(page: &mut Page, value: &str) -> Result<(f32, f32), Box<dyn Error>> {
    let numbers = |text: &str| {
        let (x, y) = text.split_once(',')?;
        Some((x.trim().parse().ok()?, y.trim().parse().ok()?))
    };
    if let Some(place) = numbers(value) {
        return Ok(place);
    }
    let script = format!(
        "{{ const found = document.querySelector({value:?}); found?.scrollIntoView({{ block: 'nearest' }});
            const box = found?.getBoundingClientRect();
            box ? `${{box.x + box.width / 2}},${{box.y + box.height / 2}}` : '' }}"
    );
    let found = page.evaluate(&script)?;
    Ok(numbers(&found).ok_or_else(|| format!("there is no {value}"))?)
}

/// A key with the modifiers in front of its name.
fn key(name: &str) -> Key {
    let mut modifiers = Modifiers::default();
    let mut key = name;
    while let Some((modifier, rest)) = key.split_once('+').filter(|(_, rest)| !rest.is_empty()) {
        match modifier {
            "Shift" => modifiers.shift = true,
            "Control" => modifiers.control = true,
            "Alt" => modifiers.alt = true,
            "Meta" => modifiers.meta = true,
            _ => break,
        }
        key = rest;
    }
    let code = match key.chars().next() {
        Some(c) if key.len() == 1 && c.is_ascii_alphabetic() => format!("Key{}", c.to_ascii_uppercase()),
        Some(c) if key.len() == 1 && c.is_ascii_digit() => format!("Digit{c}"),
        Some(' ') => "Space".to_owned(),
        Some(_) if key.len() > 1 => key.to_owned(),
        _ => String::new(),
    };
    Key { key: key.to_owned(), code, repeat: false, modifiers }
}

fn take(page: &mut Page, step: &str, size: [f32; 3]) -> Result<(), Box<dyn Error>> {
    let (kind, value) = step.split_once('=').unwrap_or((step, ""));
    let press = |page: &mut Page, name: &str| {
        let key = key(name);
        page.key_pressed(&key);
        page.key_released(&key);
    };
    let none = Modifiers::default();
    match kind {
        "click" | "double" => {
            let (x, y) = place(page, value)?;
            page.mouse_moved(x, y, none);
            page.click(x, y);
            if kind == "double" {
                page.click(x, y);
            }
        }
        "menu" => {
            let (x, y) = place(page, value)?;
            page.mouse_moved(x, y, none);
            page.mouse_pressed(x, y, 2, none);
            page.mouse_released(x, y, 2, none);
        }
        "move" => {
            let (x, y) = place(page, value)?;
            page.mouse_moved(x, y, none);
        }
        "drag" => {
            let (from, to) = value.split_once('>').ok_or("a drag needs two places")?;
            let (from, to) = (place(page, from)?, place(page, to)?);
            page.mouse_moved(from.0, from.1, none);
            page.mouse_pressed(from.0, from.1, 0, none);
            for step in 1..=DRAG.0 {
                let part = f32::from(step) / f32::from(DRAG.0);
                page.mouse_moved(from.0 + (to.0 - from.0) * part, from.1 + (to.1 - from.1) * part, none);
                page.run_until(DRAG.1, &mut |_| false);
            }
            page.mouse_released(to.0, to.1, 0, none);
        }
        "wheel" => {
            let (at, by) = value.rsplit_once(',').ok_or("the wheel needs a place and pixels")?;
            let ((x, y), by) = (place(page, at)?, by.parse()?);
            page.mouse_moved(x, y, none);
            page.wheel_turned(x, y, [0.0, by], none);
        }
        "type" => value.chars().for_each(|c| press(page, &c.to_string())),
        "key" => press(page, value),
        "picture" => _ = picture(page, value, size)?,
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
