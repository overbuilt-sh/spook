//! `cargo run --release -p spook-engine --example replay -- <address> [directory] [step]...`
//!
//! Uses a page like a person would, without a window, at the pace of a display
//! with 60 frames a second. Prints for each step how long its frames took, what
//! that was spent on, and how much moved without being asked to. With a
//! directory, `shot=name` writes pictures there, and `frames.csv` has a line
//! for each frame.
//!
//! Steps: `wheel=x,y,dx,dy,count`, `flick=x,y,dy`, `move=x,y,x,y,count`,
//! `drag=x,y,x,y,count`, `click=x,y`, `key=name`, `type=text`, `size=w,h`,
//! `run=script`, `idle=seconds` and `shot=name`.
//!
//! With `SPOOK_WHOLE=1`, nothing of earlier frames is used again. With
//! `SPOOK_THREADS=6`, that many threads draw. With `SPOOK_KEEP=1`, no decoded
//! pictures are forgotten.

use spook_engine::timing::{self, Stage, Timings, measure};
use spook_engine::{Keeper, Key, Modifiers, Page, Rasterizer, Scene, parse_address};
use std::collections::VecDeque;
use std::error::Error;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SIZE: [f32; 2] = [1440.0, 900.0];
const SCALE: f32 = 2.0;
const TICK: Duration = Duration::from_nanos(16_666_667);
const NONE: Modifiers = Modifiers { shift: false, control: false, alt: false, meta: false };

type Input = Box<dyn FnOnce(&mut Page)>;

/// Says where things are that can be seen, for finding those that move.
const PLACES: &str = "(() => { const out = []; for (const e of document.querySelectorAll('body *')) { \
    if (out.length > 1500) break; const r = e.getBoundingClientRect(); \
    if (r.width * r.height > 400 && r.bottom > 0 && r.top < innerHeight) { \
    e.__replay ??= (self.__replay = (self.__replay ?? 0) + 1); \
    out.push([e.__replay, r.x | 0, r.y | 0, r.width | 0, r.height | 0, \
    e.tagName + (e.id ? '#' + e.id : '') + (e.classList[0] ? '.' + e.classList[0] : '')].join(' ')); } } \
    return out.join('\\n'); })()";

struct Replay {
    page: Page,
    size: [f32; 2],
    /// Two buffers in turn, as in a window, and what is on them.
    pixels: [Vec<u8>; 2],
    scenes: [Option<(Scene, u32)>; 2],
    rasterizer: Rasterizer,
    is_whole: bool,
    /// Forgets pictures, unless they are all kept.
    keeper: Option<Keeper>,
    /// Which share of the pixels was drawn, for each frame of a step.
    drawn: Vec<f32>,
    directory: Option<PathBuf>,
    csv: String,
    step: String,
    start: Instant,
}

fn main() -> Result<(), Box<dyn Error>> {
    let (steps, args): (Vec<String>, Vec<String>) =
        std::env::args().skip(1).partition(|arg| arg.split('=').next().is_some_and(is_step));
    let url = args.first().and_then(|arg| parse_address(arg)).ok_or("an address is needed")?;
    let directory = args.get(1).map(PathBuf::from);
    if let Some(directory) = &directory {
        std::fs::create_dir_all(directory)?;
    }
    let mut page = Page::new(SIZE[0], SIZE[1]);
    page.set_scale(SCALE);
    let threads = std::env::var("SPOOK_THREADS").ok().and_then(|count| count.parse().ok());
    let rasterizer = page.rasterizer().on_threads(threads.unwrap_or(1));
    let mut replay = Replay {
        page,
        size: SIZE,
        pixels: Default::default(),
        scenes: Default::default(),
        rasterizer,
        is_whole: std::env::var_os("SPOOK_WHOLE").is_some(),
        keeper: if std::env::var_os("SPOOK_KEEP").is_none() { Some(Keeper::start()?) } else { None },
        drawn: Vec::new(),
        directory,
        csv: "step,time,scroll,late,script,style,layout,paint,draw,total\n".into(),
        step: "load".into(),
        start: Instant::now(),
    };
    println!(
        "{:<26} {:>6} {:>6} {:>7} {:>7} {:>7}   script style layout paint draw (ms per step; times run)",
        "step", "frames", "missed", "median", "95%", "worst"
    );
    replay.page.navigate(url);
    replay.play(VecDeque::new(), Duration::from_secs(6))?;
    for step in &steps {
        replay.step = step.chars().take(26).collect();
        replay.take(step)?;
    }
    if let Some(directory) = &replay.directory {
        std::fs::write(directory.join("frames.csv"), &replay.csv)?;
    }
    Ok(())
}

fn is_step(name: &str) -> bool {
    ["wheel", "flick", "move", "drag", "click", "key", "type", "size", "run", "idle", "shot"].contains(&name)
}

fn numbers(value: &str) -> Result<Vec<f32>, std::num::ParseFloatError> {
    value.split(',').map(str::parse).collect()
}

fn press(key: String) -> Input {
    Box::new(move |page| {
        let key = Key { key, ..Key::default() };
        page.key_pressed(&key);
        page.key_released(&key);
    })
}

/// Points on the way from one place to another.
fn way(from: [f32; 2], to: [f32; 2], count: usize) -> impl Iterator<Item = [f32; 2]> {
    (1..=count).map(move |at| {
        let share = at as f32 / count as f32;
        [0, 1].map(|axis| from[axis] + (to[axis] - from[axis]) * share)
    })
}

impl Replay {
    fn take(&mut self, step: &str) -> Result<(), Box<dyn Error>> {
        let (kind, value) = step.split_once('=').unwrap_or((step, ""));
        let mut inputs: VecDeque<Input> = VecDeque::new();
        let mut after = Duration::from_millis(300);
        match (kind, numbers(value).as_deref()) {
            ("wheel", Ok(&[x, y, dx, dy, count])) => {
                for _ in 0..count as usize {
                    inputs.push_back(Box::new(move |page| _ = page.wheel_turned(x, y, [dx, dy], NONE)));
                }
            }
            ("flick", Ok(&[x, y, mut dy])) => {
                // Fingers, and then what a trackpad sends once they are gone.
                while dy.abs() >= 1.0 {
                    let by = dy.round();
                    inputs.push_back(Box::new(move |page| _ = page.wheel_turned(x, y, [0.0, by], NONE)));
                    dy *= 0.95;
                }
            }
            ("move", Ok(&[x, y, to_x, to_y, count])) => {
                for [x, y] in way([x, y], [to_x, to_y], count as usize) {
                    inputs.push_back(Box::new(move |page| page.mouse_moved(x, y, NONE)));
                }
            }
            ("drag", Ok(&[x, y, to_x, to_y, count])) => {
                inputs.push_back(Box::new(move |page| {
                    page.mouse_moved(x, y, NONE);
                    page.mouse_pressed(x, y, 0, NONE);
                }));
                for [x, y] in way([x, y], [to_x, to_y], count as usize) {
                    inputs.push_back(Box::new(move |page| page.mouse_moved(x, y, NONE)));
                }
                inputs.push_back(Box::new(move |page| _ = page.mouse_released(to_x, to_y, 0, NONE)));
            }
            ("click", Ok(&[x, y])) => inputs.push_back(Box::new(move |page| {
                page.mouse_moved(x, y, NONE);
                page.click(x, y);
            })),
            ("size", Ok(&[width, height])) => {
                self.size = [width, height];
                inputs.push_back(Box::new(move |page| page.resize(width, height)));
            }
            ("idle", Ok(&[seconds])) => after = Duration::from_secs_f32(seconds),
            ("type", _) => inputs.extend(value.chars().map(|c| press(c.to_string()))),
            ("key", _) => inputs.push_back(press(value.to_owned())),
            ("run", _) => {
                println!("{value}\n  = {:?}", self.page.evaluate(value));
                return Ok(());
            }
            ("shot", _) => return self.shoot(value),
            _ => return Err(format!("{step} is not understood").into()),
        }
        self.play(inputs, after)
    }

    /// Goes on for as long as there is input, one for each frame, and some
    /// time after.
    fn play(&mut self, mut inputs: VecDeque<Input>, after: Duration) -> Result<(), Box<dyn Error>> {
        let mut places = self.places();
        let mut scroll = self.page.scroll();
        let mut frames: Vec<Duration> = Vec::new();
        let (mut missed, mut total) = (0, Timings::default());
        let mut shifts: Vec<String> = Vec::new();
        let mut tick = Instant::now();
        let mut end = tick + after;
        timing::take();
        loop {
            let had_input = !inputs.is_empty();
            let start = Instant::now();
            if let Some(input) = inputs.pop_front() {
                input(&mut self.page);
                end = start + after;
            }
            self.page.poll();
            let drew = self.page.needs_drawing();
            if drew {
                self.render();
            }
            let took = start.elapsed();
            let timings = timing::take();
            for stage in 0..5 {
                total.spent[stage] += timings.spent[stage];
                total.count[stage] += timings.count[stage];
            }
            if drew {
                frames.push(took);
                self.note(&timings, took, start.duration_since(tick));
                let (new, now) = (self.places(), self.page.scroll());
                shifts.extend(moved(&places, &new, now - scroll, self.start.elapsed()));
                (places, scroll) = (new, now);
                // Looking for what moved is no work of the page.
                timing::take();
                tick = tick.max(Instant::now() - took);
            }
            if !had_input && Instant::now() >= end {
                break;
            }
            tick += TICK;
            while tick < Instant::now() {
                tick += TICK;
                missed += 1;
            }
            // The page wakes up in between, as it would in a window.
            self.page.run_until(tick.saturating_duration_since(Instant::now()), &mut |_| false);
        }
        frames.sort();
        let at = |share: f32| frames.get((frames.len() as f32 * share) as usize).copied().unwrap_or_default();
        let ms = |time: Duration| time.as_secs_f32() * 1000.0;
        print!(
            "{:<26} {:>6} {missed:>6} {:>7.1} {:>7.1} {:>7.1}  ",
            self.step,
            frames.len(),
            ms(at(0.5)),
            ms(at(0.95)),
            ms(frames.last().copied().unwrap_or_default())
        );
        for (spent, count) in total.spent.iter().zip(total.count) {
            print!(" {:.0}/{count}", ms(*spent));
        }
        let drawn = std::mem::take(&mut self.drawn);
        let share = drawn.iter().sum::<f32>() / drawn.len().max(1) as f32;
        println!("  new {:.0}%  scroll {:.0}", share * 100.0, self.page.scroll());
        for shift in shifts.iter().take(12) {
            println!("    {shift}");
        }
        if shifts.len() > 12 {
            println!("    and {} more", shifts.len() - 12);
        }
        Ok(())
    }

    fn render(&mut self) {
        let [width, height] = self.size.map(|side| (side * SCALE) as u32);
        self.pixels.swap(0, 1);
        self.scenes.swap(0, 1);
        let pixels = &mut self.pixels[0];
        pixels.resize((width * height * 4) as usize, 0);
        let scene = self.page.scene(SCALE);
        let old = self.scenes[0].take().filter(|(_, old)| *old == width && !self.is_whole);
        let rasterizer = &mut self.rasterizer;
        measure(Stage::Draw, || match &old {
            Some((old, _)) => rasterizer.redraw(old, &scene, pixels, width, height, SCALE),
            None => rasterizer.draw(&scene, pixels, width, height, SCALE),
        });
        self.drawn.push(rasterizer.drawn() as f32 / (width * height) as f32);
        if let Some(keeper) = &self.keeper {
            keeper.show(0, scene.pictures([width, height], SCALE));
        }
        self.scenes[0] = Some((scene, width));
    }

    fn note(&mut self, timings: &Timings, took: Duration, late: Duration) {
        let ms = |time: Duration| format!("{:.2}", time.as_secs_f32() * 1000.0);
        let stages = timings.spent.map(ms).join(",");
        let (time, scroll) = (ms(self.start.elapsed()), self.page.scroll());
        let step = self.step.replace(',', " ");
        _ = writeln!(self.csv, "{step},{time},{scroll},{},{stages},{}", ms(late), ms(took));
    }

    fn places(&mut self) -> Vec<(u32, [f32; 4], String)> {
        // Asking would run scripts in a page that has none.
        if std::env::var_os("SPOOK_SHIFTS").is_none() {
            return Vec::new();
        }
        let text = self.page.evaluate(PLACES).unwrap_or_default();
        let parse = |line: &str| {
            let mut fields = line.splitn(6, ' ');
            let id = fields.next()?.parse().ok()?;
            let mut number = || fields.next()?.parse::<f32>().ok();
            let rect = [number()?, number()?, number()?, number()?];
            Some((id, rect, fields.next()?.to_owned()))
        };
        text.lines().filter_map(parse).collect()
    }

    fn shoot(&mut self, name: &str) -> Result<(), Box<dyn Error>> {
        let Some(directory) = self.directory.clone() else { return Err("shots need a directory".into()) };
        self.render();
        let [width, height] = self.size.map(|side| (side * SCALE) as u32);
        write_png(&directory.join(format!("{name}.png")), &self.pixels[0], width, height)
    }
}

/// What is somewhere else than before, other than by scrolling. Only the
/// outermost of what moved together counts.
fn moved(
    old: &[(u32, [f32; 4], String)],
    new: &[(u32, [f32; 4], String)],
    scrolled: f32,
    time: Duration,
) -> Vec<String> {
    let mut found = Vec::new();
    let mut last = [0.0; 2];
    for (id, rect, name) in new {
        let Some((_, before, _)) = old.iter().find(|(other, ..)| other == id) else { continue };
        let by = [rect[0] - before[0], rect[1] - before[1]];
        let is_scroll = by[0] == 0.0 && (by[1] + scrolled).abs() < 2.0;
        if is_scroll || by.iter().all(|by| by.abs() < 2.0) || by == last {
            continue;
        }
        last = by;
        found.push(format!("{:.2} s: {name} moved by {:.0}, {:.0}", time.as_secs_f32(), by[0], by[1]));
    }
    found
}

fn write_png(path: &Path, pixels: &[u8], width: u32, height: u32) -> Result<(), Box<dyn Error>> {
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.set_compression(png::Compression::Fast);
    encoder.write_header()?.write_image_data(pixels)?;
    Ok(())
}
