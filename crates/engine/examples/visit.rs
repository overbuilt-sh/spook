//! `cargo run --release -p spook-engine --example visit [width] [height]`
//!
//! Opens pages for `tests/sites/visit.py`. Reads one step per line, as a list in
//! JSON such as `["click", 10, 20]`, and answers each with a line that says
//! where the page is, what it wrote to the console and what it could not load.

#[path = "wpt/devices.rs"]
mod devices;

use serde_json::{Value, json};
use spook_engine::{Key, Modifiers, Page, Permit, Services, parse_address};
use spook_net::ports;
use spook_net::{
    Done, Ended, Error as NetError, Event, EventStream, Limits, Loading, Loads, Place, Request, Response,
    Socket, Tell, TellSocket, TellStream, Url, policies::Space,
};
use std::error::Error;
use std::io::{BufRead, Write};
use std::path::Path;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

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
    let sizes: Result<Vec<u32>, _> = std::env::args().skip(1).map(|size| size.parse()).collect();
    let (width, height) = match sizes?.as_slice() {
        [width, height] => (*width, *height),
        _ => (1280, 800),
    };
    let failed = Failed::default();
    let mut services = Services::default();
    services.network = Arc::new(Watched { network: services.network, failed: failed.clone() });
    let mut page = Page::with_services(width as f32, height as f32, services);
    for line in std::io::stdin().lock().lines() {
        let step: Vec<Value> = serde_json::from_str(&line?)?;
        let start = Instant::now();
        let result = take(&mut page, &step, (width, height));
        let messages: Vec<_> = page.messages().into_iter().map(|m| json!([m.level, m.text])).collect();
        let (result, error) = match result {
            Ok(result) => (result, Value::Null),
            Err(error) => (Value::Null, error.to_string().into()),
        };
        let answer = json!({
            "result": result,
            "error": error,
            "url": page.url().map(Url::as_str),
            "title": page.title(),
            "messages": messages,
            "failed": failed.take(),
            "seconds": start.elapsed().as_secs_f32(),
        });
        println!("{answer}");
        std::io::stdout().flush()?;
    }
    Ok(())
}

fn take(page: &mut Page, step: &[Value], size: (u32, u32)) -> Result<Value, Box<dyn Error>> {
    let text = |index: usize| step.get(index).and_then(Value::as_str).unwrap_or_default();
    let number = |index: usize| step.get(index).and_then(Value::as_f64).unwrap_or_default() as f32;
    match text(0) {
        "open" => page.navigate(parse_address(text(1)).ok_or("that is not an address")?),
        // A camera and a microphone that are not there, which every page may use.
        "devices" => page.set_permits(Some(Rc::new(|_, _| Permit::Granted))),
        // All of this time, with those devices.
        "stay" => page.run_until(Duration::from_secs_f32(number(1)), &mut |page| {
            page.device_lists().into_iter().for_each(|tell| tell(devices::all()));
            page.openings().into_iter().for_each(devices::open);
            page.sharings().into_iter().for_each(devices::share);
            false
        }),
        // Until the page rests, but no longer than this.
        "wait" => {
            page.run_until(Duration::from_secs_f32(number(1)), &mut |page| {
                !page.is_loading() && page.is_at_rest()
            });
        }
        "run" => return Ok(page.evaluate(text(1))?.into()),
        "move" => page.mouse_moved(number(1), number(2), Modifiers::default()),
        "click" => {
            page.mouse_moved(number(1), number(2), Modifiers::default());
            page.click(number(1), number(2));
        }
        "wheel" => _ = page.wheel_turned(number(1), number(2), [0.0, number(3)], Modifiers::default()),
        "type" => text(1).chars().for_each(|c| press(page, c.to_string())),
        "key" => press(page, text(1).to_owned()),
        "back" => page.go_back(),
        "picture" => picture(page, Path::new(text(1)), size)?,
        step => return Err(format!("there is no step called {step:?}").into()),
    }
    Ok(Value::Null)
}

fn press(page: &mut Page, key: String) {
    let key = Key { key, ..Key::default() };
    page.key_pressed(&key);
    page.key_released(&key);
}

fn picture(page: &mut Page, path: &Path, (width, height): (u32, u32)) -> Result<(), Box<dyn Error>> {
    let mut pixels = vec![0; width as usize * height as usize * 4];
    if !page.render(&mut pixels, width, height, 1.0) {
        return Err("the page could not be drawn".into());
    }
    let mut encoder = png::Encoder::new(std::fs::File::create(path)?, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&pixels)?;
    Ok(())
}

/// What did not load since the last step: what it was for, its address, and why.
#[derive(Clone, Default)]
struct Failed(Arc<Mutex<Vec<Value>>>);

impl Failed {
    fn take(&self) -> Vec<Value> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn add(&self, (kind, url): &(String, Url), why: String) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.push(json!([kind, url.as_str(), why]));
    }

    fn check(&self, asked: &(String, Url), status: u16) {
        if status >= 400 {
            self.add(asked, status.to_string());
        }
    }

    fn check_end<T>(&self, asked: &(String, Url), result: &Result<T, NetError>) {
        if let Err(error) = result {
            self.add(asked, error.to_string());
        }
    }
}

/// The network, with notes of what fails.
struct Watched {
    network: Arc<dyn Loads>,
    failed: Failed,
}

fn asked(request: &Request) -> (String, Url) {
    (format!("{:?}", request.destination).to_lowercase(), request.url.clone())
}

impl Loads for Watched {
    fn load(&self, request: Request, done: Done) -> Loading {
        let (failed, asked) = (self.failed.clone(), asked(&request));
        let done = move |result: Result<Response, NetError>| {
            match &result {
                Ok(response) => failed.check(&asked, response.status),
                Err(_) => failed.check_end(&asked, &result),
            }
            done(result);
        };
        self.network.load(request, Box::new(done))
    }

    fn start(&self, request: Request, mut tell: Tell) -> Loading {
        let (failed, asked) = (self.failed.clone(), asked(&request));
        let tell = move |event: Event| {
            match &event {
                Event::Start(response) => failed.check(&asked, response.status),
                Event::Sent(_) | Event::Data(_) => {}
                Event::End(result) => failed.check_end(&asked, result),
            }
            tell(event);
        };
        self.network.start(request, Box::new(tell))
    }

    fn preconnect(&self, url: &Url, place: Option<&Place>, with_credentials: bool, reach: Space) {
        self.network.preconnect(url, place, with_credentials, reach);
    }

    fn prepare_name(&self, url: &Url, place: Option<&Place>) {
        self.network.prepare_name(url, place);
    }

    fn open_socket(
        &self,
        request: Request,
        origin: String,
        protocols: Vec<String>,
        limits: Limits,
        tell: TellSocket,
    ) -> Socket {
        self.network.open_socket(request, origin, protocols, limits, tell)
    }

    fn open_ports(&self, settings: ports::Settings, tell: ports::Tell) -> ports::Ports {
        self.network.open_ports(settings, tell)
    }

    fn listen(&self, request: Request, ended: Ended, tell: TellStream) -> EventStream {
        self.network.listen(request, ended, tell)
    }

    fn storage_to_clear(&self) -> Vec<String> {
        self.network.storage_to_clear()
    }
}
