//! A software window driven over stdin, with no desktop profile or listening port.
use super::*;
use serde_json::{Value, json};
use spook_compositor::Software;
use std::io::{self, BufRead, Write};
use std::sync::{Arc, mpsc};

const HELP: &str = "\
spook [command ...]  (no arguments: one command per line, JSON replies)
open URL | new [URL] | tabs | select ID | close | back | forward | reload | stop
state | wait MS | until JS_EXPRESSION | resize WIDTH HEIGHT | screenshot PATH
click X Y | move X Y | down | up | scroll DX DY | key NAME | type TEXT
eval JS | inspect CSS_SELECTOR | text | console | resources | metrics | quit";
const BAR: TitleBar = TitleBar { height: 46.0, inset: 90.0 };
const LIMIT: Duration = Duration::from_secs(30);
type Reply = Result<Value, String>;

struct Session {
    window: Browser,
    canvas: Software,
    frames: u64,
    draws: u64,
    draw_time: Duration,
    since: Instant,
    dismissed: u64,
}

fn ms(time: Duration) -> f64 {
    time.as_secs_f64() * 1000.0
}

fn pair(arg: &str) -> Result<[f32; 2], String> {
    let mut parts = arg.split_whitespace();
    let mut number = || parts.next()?.parse::<f32>().ok().filter(|n| n.is_finite() && n.abs() <= 100_000.0);
    match (number(), number(), parts.next()) {
        (Some(x), Some(y), None) => Ok([x, y]),
        _ => Err("expected two finite numbers in ±100000".into()),
    }
}

fn state(tab: &Tab) -> Value {
    json!({"id":tab.id, "title":tab.title(), "url":tab.url().map(Url::as_str),
        "loading":tab.is_loading(), "broken":tab.is_broken, "failed":tab.state.failure.is_some(),
        "can_back":tab.state.can_go(-1), "can_forward":tab.state.can_go(1)})
}

impl Session {
    fn draw(&mut self) {
        let size = (self.window.size.0 as u32, self.window.size.1 as u32);
        let start = Instant::now();
        self.canvas.start(size);
        self.window.draw(&mut self.canvas, size);
        self.draw_time += start.elapsed();
        self.draws += 1;
    }

    // Keep consuming frames and answering dialogs even while stdin is idle or a script runs.
    fn pump(&mut self, wait: Duration) {
        let shared = self.window.shared.clone();
        for index in 0..64 {
            let next = shared.next_news().or_else(|| if index == 0 { shared.pages.wait(wait) } else { None });
            let Some(news) = next else { break };
            match news {
                News::Asks(..) | News::Download(..) => self.dismissed += 1,
                other => {
                    self.frames += u64::from(matches!(other, News::Frame(..)));
                    if let Some(news) = shared.receive(other) {
                        self.window.receive(news);
                    }
                }
            }
        }
        if self.window.needs_drawing() || self.window.next_frame() == Some(Duration::ZERO) {
            self.window.go_on();
            self.draw();
        }
        self.window.effects.clear();
    }

    fn wait(&mut self, duration: Duration) {
        let end = Instant::now() + duration;
        while Instant::now() < end {
            self.pump((end - Instant::now()).min(Duration::from_millis(16)));
        }
    }

    fn page(&mut self, work: impl FnOnce(&mut Page) -> Reply + Send + 'static) -> Reply {
        let tab = self.window.tabs.active();
        if tab.screen.is_some() || tab.is_broken {
            return Err("open a page first".into());
        }
        let (tx, rx) = mpsc::channel();
        self.window.send(Order::Inspect(
            tab.id,
            Box::new(move |page| {
                let _ = tx.send(work(page));
            }),
        ));
        let start = Instant::now();
        loop {
            match rx.try_recv() {
                Ok(reply) => return reply,
                Err(mpsc::TryRecvError::Disconnected) => return Err("page unavailable".into()),
                Err(_) if start.elapsed() >= LIMIT => return Err("page did not respond in 30s".into()),
                Err(_) => self.pump(Duration::from_millis(2)),
            }
        }
    }

    fn metrics(&mut self) -> Reply {
        let mut result = self.page(|_| {
            let times = spook_engine::timing::take();
            let mut stages = json!({});
            for (i, name) in ["script", "style", "layout", "paint", "draw"].iter().enumerate() {
                stages[*name] = json!({"ms": ms(times.spent[i]), "count":times.count[i]});
            }
            Ok(json!({"page_thread":stages}))
        })?;
        result["interval_ms"] = json!(ms(self.since.elapsed()));
        self.since = Instant::now();
        result["page_frames"] = json!(std::mem::take(&mut self.frames));
        result["window_draws"] = json!(std::mem::take(&mut self.draws));
        result["window_draw_ms"] = json!(ms(std::mem::take(&mut self.draw_time)));
        result["dismissed_dialogs_or_downloads"] = json!(std::mem::take(&mut self.dismissed));
        let pid = std::process::id();
        result["pid"] = json!(pid);
        result["rss_kib"] = json!(
            std::process::Command::new("/bin/ps")
                .args(["-o", "rss=", "-p", &pid.to_string()])
                .output()
                .ok()
                .and_then(|out| String::from_utf8_lossy(&out.stdout).trim().parse::<u64>().ok())
        );
        Ok(result)
    }

    fn execute(&mut self, command: &str, arg: &str) -> Reply {
        let w = &mut self.window;
        match command {
            "help" | "--help" => return Ok(json!(HELP)),
            "open" | "new" => {
                let url = if command == "new" && arg.is_empty() {
                    None
                } else {
                    Some(spook_engine::parse_address(arg).ok_or("expected URL or file")?)
                };
                if command == "new" {
                    w.new_tab();
                }
                if let Some(url) = url {
                    w.navigate(url);
                    let start = Instant::now();
                    while self.window.tabs.active().is_loading() {
                        if start.elapsed() >= LIMIT {
                            return Err("loading exceeded 30s; use state or stop".into());
                        }
                        self.pump(Duration::from_millis(10));
                    }
                }
            }
            "tabs" => {
                return Ok(
                    json!({"active":w.tabs.active().id,"tabs":w.tabs.iter().map(state).collect::<Vec<_>>()}),
                );
            }
            "select" => {
                let id = arg.parse().map_err(|_| "expected a tab id")?;
                w.tabs.get(id).ok_or("unknown tab")?;
                w.select(id);
            }
            "close" if w.tabs.len() > 1 => w.run(Command::CloseTab(None)),
            "close" => return Err("use quit for the last tab".into()),
            "back" => w.run(Command::Back),
            "forward" => w.run(Command::Forward),
            "reload" => w.run(Command::Reload),
            "stop" => w.run(Command::Stop),
            "resize" => {
                let [x, y] = pair(arg)?;
                if !(320.0..=4096.0).contains(&x) || !(240.0..=4096.0).contains(&y) {
                    return Err("window size must be 320x240 to 4096x4096".into());
                }
                w.resize(x.round(), y.round(), 1.0, BAR);
                self.draw();
            }
            "click" | "move" => {
                let [x, y] = pair(arg)?;
                w.mouse_moved(x, y, Modifiers::default());
                if command == "click" {
                    w.mouse_pressed(0, Modifiers::default());
                    w.mouse_released(0, Modifiers::default());
                }
            }
            "down" => w.mouse_pressed(0, Modifiers::default()),
            "up" => w.mouse_released(0, Modifiers::default()),
            "scroll" => w.wheel(pair(arg)?, Modifiers::default()),
            "key" | "type" if !arg.is_empty() => {
                let mut press = |name: &str, text: Option<&str>| {
                    let key = Key { key: name.into(), ..Key::default() };
                    w.key_pressed(&key, text);
                    w.key_released(key);
                };
                if command == "key" {
                    press(arg, None);
                } else {
                    for c in arg.chars() {
                        let text = c.to_string();
                        press(&text, Some(&text));
                    }
                }
            }
            "wait" => {
                let time =
                    arg.parse::<u64>().ok().filter(|n| *n <= 300_000).ok_or("expected 0..300000 ms")?;
                self.wait(Duration::from_millis(time));
            }
            "until" => {
                let start = Instant::now();
                loop {
                    let source = format!("Boolean({arg})");
                    if self.page(move |p| p.evaluate(&source).map(Value::String))? == "true" {
                        break;
                    }
                    if start.elapsed() >= LIMIT {
                        return Err("condition timed out".into());
                    }
                    self.wait(Duration::from_millis(40));
                }
            }
            "eval" => {
                let source = arg.to_owned();
                return self.page(move |p| {
                    use spook_engine::timing::{Stage, measure};
                    measure(Stage::Script, || p.evaluate(&source)).map(Value::String)
                });
            }
            "text" => return self.page(|p| p.evaluate("document.body?.innerText ?? ''").map(Value::String)),
            "inspect" | "resources" => {
                let source = if command == "resources" {
                    "JSON.stringify(performance.getEntriesByType('resource').map(e=>({name:e.name,start:e.startTime,ms:e.duration,type:e.initiatorType})))".to_owned()
                } else {
                    format!(
                        "JSON.stringify(Array.from(document.querySelectorAll({})).slice(0,100).map(e=>{{const r=e.getBoundingClientRect();return {{tag:e.localName,id:e.id,text:e.textContent.slice(0,256),rect:[r.x,r.y,r.width,r.height]}}}}))",
                        json!(arg)
                    )
                };
                return self
                    .page(move |p| serde_json::from_str(&p.evaluate(&source)?).map_err(|e| e.to_string()));
            }
            "console" => {
                return self.page(|p| {
                    Ok(Value::Array(
                        p.messages().into_iter().map(|m| json!({"level":m.level,"text":m.text})).collect(),
                    ))
                });
            }
            "metrics" => return self.metrics(),
            "screenshot" => {
                self.draw();
                let (x, y) = self.window.size;
                let file = std::fs::File::create_new(arg).map_err(|e| e.to_string())?;
                let mut encoder = png::Encoder::new(file, x as u32, y as u32);
                encoder.set_color(png::ColorType::Rgba);
                encoder
                    .write_header()
                    .and_then(|mut writer| writer.write_image_data(self.canvas.pixels()))
                    .map_err(|e| e.to_string())?;
                return Ok(json!({"path":arg,"size":[x,y]}));
            }
            "state" => {}
            _ => return Err("unknown or incomplete command; try help".into()),
        }
        self.pump(Duration::ZERO);
        let mut result = state(self.window.tabs.active());
        result["page_rect"] = json!(self.window.page_rect());
        Ok(result)
    }
}

pub(crate) fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(2).collect::<Vec<_>>();
    if matches!(args.first().map(String::as_str), Some("--help" | "help")) {
        println!("{HELP}");
        return Ok(());
    }
    let pages = Pages::start(Arc::new(|| {}), None, None)?;
    let shared = Shared::new(pages, Store::new(None));
    let mut window = Browser::new(shared.clone(), shared.space(FIRST), false);
    window.new_tab();
    window.resize(1280.0, 900.0, 1.0, BAR);
    let mut session = Session {
        window,
        canvas: Software::default(),
        frames: 0,
        draws: 0,
        draw_time: Duration::ZERO,
        since: Instant::now(),
        dismissed: 0,
    };
    session.draw();
    let (tx, rx) = mpsc::sync_channel(1);
    if args.is_empty() {
        std::thread::spawn(move || {
            for line in io::stdin().lock().lines() {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
    } else {
        tx.send(Ok(args.join(" ")))?;
        drop(tx);
    }
    let mut failed = false;
    loop {
        let line = match rx.try_recv() {
            Ok(line) => line?,
            Err(mpsc::TryRecvError::Disconnected) => break,
            Err(_) => {
                session.pump(Duration::from_millis(16));
                continue;
            }
        };
        let (command, arg) = line.split_once(' ').unwrap_or((&line, ""));
        if command == "quit" {
            break;
        }
        if command.is_empty() {
            continue;
        }
        let start = Instant::now();
        let reply = match session.execute(command, arg) {
            Ok(data) => json!({"ok":true,"data":data,"elapsed_ms":ms(start.elapsed())}),
            Err(error) => {
                failed = true;
                json!({"ok":false,"error":error,"elapsed_ms":ms(start.elapsed())})
            }
        };
        println!("{reply}");
        io::stdout().flush()?;
    }
    if failed {
        return Err("one or more commands failed".into());
    }
    Ok(())
}
