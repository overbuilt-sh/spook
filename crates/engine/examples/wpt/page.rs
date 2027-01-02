//! Runs single tests, in a process that may crash.

use crate::devices;
use crate::server::{self, Address};
use spook_dom::{Document, Element};
use spook_engine::accessibility::{Id, Mark};
use spook_engine::{
    Clip, Cookie, Key, Modifiers, NoPlace, NoticeOrder, Noticed, Page, Permission, Permit, Place, Scene,
    Seeker, Services, Sheet, TellPermit, Url, trust_only,
};
use std::cell::{Cell, RefCell};
use std::error::Error;
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

/// Paper is this large, as all browsers agree for these tests.
const PAPER: [f32; 2] = [5.0 * 96.0, 3.0 * 96.0];
const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;
/// As long as the harness gives tests, or those that ask for more.
const NORMAL: Duration = Duration::from_secs(10);
const LONG: Duration = Duration::from_secs(60);

/// Runs the tests that are asked for on the standard input. Each has one line
/// of output: the status, how many of its subtests passed and how many there
/// are, and then those that failed.
pub fn work(origin: &Address) -> Result<(), Box<dyn Error>> {
    trust_only(&origin.certificate, server::names());
    let first = Page::new(WIDTH as f32, HEIGHT as f32);
    for path in std::io::stdin().lines() {
        println!("{}", test(&first, origin, &path?).unwrap_or_else(|| "error\t0\t0".into()));
    }
    Ok(())
}

/// A page that knows nothing of those before it.
fn fresh(first: &Page) -> Page {
    match std::env::var_os("SPOOK_APART") {
        Some(_) => first.sibling_with(apart().expect("a channel")),
        None => first.private_sibling(),
    }
}

/// The network and stored data as pages in another process have them.
#[cfg(unix)]
fn apart() -> Result<Services, Box<dyn Error>> {
    let services = Services::default();
    // Tests look at cookies as only users can.
    let browser = services.browser.clone();
    let (own, other) = spook_ipc::Channel::pair()?;
    std::thread::spawn(move || match spook_remote::serve(own, services, spook_remote::Rules::default()) {
        spook_ipc::Error::Closed => {}
        error => eprintln!("{error}"),
    });
    let far = spook_remote::connect(spook_ipc::Channel::from_handle(other)?, |_| ())?;
    Ok(Services { browser, ..far })
}

#[cfg(not(unix))]
fn apart() -> Result<Services, Box<dyn Error>> {
    Err("there are no channels here yet".into())
}

fn test(first: &Page, origin: &Address, path: &str) -> Option<String> {
    let has = |parts: &[&str]| parts.iter().any(|part| path.contains(part));
    let origin = if has(&[".h2.", "wpt_flags=h2"]) {
        &origin.http2
    } else if has(&[".https.", ".serviceworker", "wpt_flags=https"]) {
        &origin.https
    } else {
        &origin.http
    };
    let url = origin.join(path).ok()?;
    let source = fetch(&url)?;
    let document = parse(path.split('?').next().unwrap_or(path), &source);
    if source.contains("testharness.js") {
        return harness(first, url, &document);
    }
    drawing(first, &url, &source, &document).map(|status| format!("{status}\t0\t0"))
}

/// What a test sets up around its page.
#[derive(Default)]
struct Surroundings {
    /// For each [`Permission`].
    permits: Rc<[Cell<Permit>; 4]>,
    /// Where the user is, or why nobody knows, and since when.
    place: Option<(Result<Place, NoPlace>, f64)>,
    seekers: Vec<Seeker>,
    /// Questions stay open, as nobody is there.
    questions: Vec<(Permission, TellPermit)>,
}

fn now() -> f64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs_f64() * 1000.0
}

impl Surroundings {
    fn new(page: &mut Page) -> Self {
        let own = Self::default();
        let permits = own.permits.clone();
        page.set_permits(Some(Rc::new(move |permission, _| permits[permission as usize].get())));
        own
    }

    fn serve(&mut self, page: &mut Page) {
        for (permission, tell) in page.permission_requests() {
            if !matches!(permission, Permission::Camera | Permission::Microphone) {
                self.questions.push((permission, tell));
                continue;
            }
            // Many tests only say that somebody has to agree, and the runners of
            // other browsers do. Nothing real is behind it.
            self.permits[permission as usize].set(Permit::Granted);
            page.permits_changed();
            tell(Permit::Granted);
        }
        for order in page.notices() {
            if let NoticeOrder::Show(notice) = order {
                page.noticed(notice.id, Noticed::Shown);
            }
        }
        self.seekers.extend(page.seekers());
        page.device_lists().into_iter().for_each(|tell| tell(devices::all()));
        page.openings().into_iter().for_each(devices::open);
        page.sharings().into_iter().for_each(devices::share);
        let (place, since) = self.place.unwrap_or((Err(NoPlace::Unavailable), f64::NEG_INFINITY));
        // Who knows the place already only wants the next one.
        let is_new = |seeker: &mut Seeker| seeker.after == f64::NEG_INFINITY || since > seeker.after;
        for seeker in self.seekers.extract_if(.., is_new) {
            seeker.tell(place.map(|place| Place { time: now(), ..place }));
        }
    }
}

/// Does the next thing that a test wants of the user, if there is any. See
/// `driver.js`.
fn drive(page: &mut Page, around: &mut Surroundings) -> bool {
    around.serve(page);
    let step = page.evaluate("self.__driver ? __driver.next() : ''").unwrap_or_default();
    let mut fields = step.split('\t');
    let kind = fields.next().unwrap_or("");
    let held: u8 = fields.next().and_then(|field| field.parse().ok()).unwrap_or(0);
    let modifiers =
        Modifiers { shift: held & 1 != 0, control: held & 2 != 0, alt: held & 4 != 0, meta: held & 8 != 0 };
    let fields: Vec<&str> = fields.collect();
    let text = |index: usize| fields.get(index).copied().unwrap_or("");
    let number = |index: usize| text(index).parse::<f32>().unwrap_or(0.0);
    let [x, y] = [number(0), number(1)];
    match kind {
        "" => return false,
        "again" => {}
        "useActivation" => _ = page.use_up_activation(),
        "cookies" => {
            let cookies: Vec<String> = page.cookies().iter().map(describe).collect();
            let _ = page.evaluate(&format!("__driver.answer = [{}]; ''", cookies.join(", ")));
        }
        "role" => {
            let found = page.role_and_name("__driver.element");
            let answer =
                found.map(|(_, role, name)| format!("{{role: {}, label: {}}}", quoted(role), quoted(&name)));
            let _ = page.evaluate(&format!("__driver.answer = {}; ''", answer.unwrap_or("null".into())));
        }
        "accessible" => {
            let answer = accessible(page, text(0)).unwrap_or("null".into());
            let _ = page.evaluate(&format!("__driver.answer = {answer}; ''"));
        }
        "report" => page.report_test(&fields.join("\t")),
        "permit" => {
            let permit = match text(1) {
                "granted" => Permit::Granted,
                "denied" => Permit::Denied,
                _ => Permit::Ask,
            };
            match text(0) {
                "geolocation" => around.permits[Permission::Location as usize].set(permit),
                "notifications" => around.permits[Permission::Notifications as usize].set(permit),
                "camera" => around.permits[Permission::Camera as usize].set(permit),
                "microphone" => around.permits[Permission::Microphone as usize].set(permit),
                _ => {}
            }
            page.permits_changed();
        }
        "anyPlace" => around.place = None,
        "noPlace" => around.place = Some((Err(NoPlace::Unavailable), now())),
        "place" => {
            let number = |index: usize| text(index).parse::<f64>().ok();
            let place = Place {
                latitude: number(0).unwrap_or_default(),
                longitude: number(1).unwrap_or_default(),
                accuracy: number(2).unwrap_or_default(),
                altitude: number(3),
                altitude_accuracy: number(4),
                heading: number(5),
                speed: number(6),
                time: 0.0,
            };
            around.place = Some((Ok(place), now()));
        }
        "deleteCookies" => page.remove_cookies(),
        "keyDown" | "keyUp" => {
            let (key, code) = (text(0).to_owned(), text(1).to_owned());
            let key = Key { key, code, modifiers, ..Key::default() };
            if kind == "keyUp" {
                page.key_released(&key);
            } else if page.key_pressed(&key) {
                use_clipboard(page, &key);
            }
        }
        "pointerMove" => page.mouse_moved(x, y, modifiers),
        "pointerDown" => page.mouse_pressed(x, y, number(2) as u8, modifiers),
        "pointerUp" => _ = page.mouse_released(x, y, number(2) as u8, modifiers),
        "scroll" => _ = page.wheel_turned(x, y, [number(2), number(3)], modifiers),
        other => unreachable!("the step {other}"),
    }
    true
}

thread_local!(static CLIPBOARD: RefCell<Clip> = RefCell::default());

/// What the browser around a page does with the keys for the clipboard. There
/// is one for each process, not that of the system.
fn use_clipboard(page: &mut Page, key: &Key) {
    let Modifiers { control, meta, .. } = key.modifiers;
    if !if cfg!(target_os = "macos") { meta } else { control } {
        return;
    }
    let letter = key.key.to_ascii_lowercase();
    match letter.as_str() {
        "c" | "x" => {
            if let Some(clip) = page.copy(letter == "x") {
                CLIPBOARD.set(clip);
            }
        }
        "v" => {
            // A script may have written something.
            if let Some(clip) = page.copied() {
                CLIPBOARD.set(clip);
            }
            page.paste(&CLIPBOARD.with_borrow(Clip::clone));
        }
        _ => {}
    }
}

/// A text in a script.
fn quoted(text: &str) -> String {
    let units: Vec<String> = text.encode_utf16().map(|unit| format!("\\u{unit:04x}")).collect();
    format!("\"{}\"", units.concat())
}

/// What a screen reader hears of something, in a script. Without its `name`,
/// that is the element that the driver holds.
fn accessible(page: &mut Page, name: &str) -> Option<String> {
    let id = match name.split_once(':') {
        Some((node, part)) => Id { node: node.parse().ok()?, part: part.parse().ok()? },
        None => page.role_and_name("__driver.element")?.0,
    };
    page.read_accessible();
    let (node, parent) = page.accessible_node(id)?;
    let name = |id: &Id| format!("'{}:{}'", id.node, id.part);
    let children: Vec<String> = node.children.iter().map(name).collect();
    let mark = |mark: Option<Mark>| mark.map_or("undefined".to_owned(), |mark| quoted(mark.name()));
    Some(format!(
        "{{accessibilityId: {}, parent: {}, children: [{}], role: {}, label: {}, checked: {}, pressed: {}}}",
        name(&id),
        parent.as_ref().map_or("null".to_owned(), name),
        children.join(", "),
        quoted(node.role.name()),
        quoted(&node.name),
        mark(node.checked),
        mark(node.pressed),
    ))
}

/// A cookie as <https://w3c.github.io/webdriver/#cookies> wants it, in a script.
fn describe(cookie: &Cookie) -> String {
    let since = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    let expiry = cookie.expires.map(|time| format!(", expiry: {}", since(time))).unwrap_or_default();
    format!(
        "{{name: {}, value: {}, path: {}, domain: {}, secure: {}, httpOnly: {}, sameSite: '{:?}'{expiry}}}",
        quoted(&cookie.name),
        quoted(&cookie.value),
        quoted(&cookie.path),
        quoted(&cookie.domain),
        cookie.secure,
        cookie.http_only,
        cookie.same_site,
    )
}

fn harness(first: &Page, url: Url, document: &Document) -> Option<String> {
    let is_long = elements(document, "meta")
        .any(|meta| meta.attr("name") == Some("timeout") && meta.attr("content") == Some("long"));
    let mut page = fresh(first);
    page.set_opens_windows(true);
    let mut around = Surroundings::new(&mut page);
    page.navigate(url);
    let end = Instant::now() + if is_long { LONG } else { NORMAL };
    let mut report = String::new();
    // Each question wakes the page, which would keep one busy that only waits.
    let (mut asked, mut in_a_row) = (Instant::now(), 0);
    page.run_until(if is_long { LONG } else { NORMAL }, &mut |page| {
        if page.is_loading() {
            return false;
        }
        in_a_row = if asked.elapsed() < Duration::from_millis(2) { in_a_row + 1 } else { 0 };
        if in_a_row > 200 {
            std::thread::sleep(Duration::from_millis(2));
            in_a_row = 200;
        }
        asked = Instant::now();
        while Instant::now() < end && drive(page, &mut around) {}
        report = page.evaluate("self.__report || ''").unwrap_or_default();
        if report.is_empty() && (page.is_at_rest() || Instant::now() >= end) {
            // Without anything left to do, no result can come anymore.
            let _ = page.evaluate("typeof timeout === 'function' && timeout()");
            report = page.evaluate("self.__report || ''").unwrap_or_default();
            return true;
        }
        !report.is_empty()
    });
    let mut lines = report.lines();
    let status = lines.next().and_then(|line| line.split('\t').next()).unwrap_or("");
    let (all, failed): (Vec<&str>, Vec<&str>) =
        (lines.clone().collect(), lines.filter(|line| !line.starts_with("0\t")).collect());
    let passed = all.len() - failed.len();
    let status = match status {
        "0" if failed.is_empty() && passed > 0 => "pass",
        "0" => "fail",
        "2" => "timeout",
        _ => "error",
    };
    let details = if status == "error" {
        let messages = page.messages();
        let first = messages.iter().map(|message| format!("{message:?}")).next().unwrap_or_default();
        format!("{} / {first}", report.lines().next().unwrap_or("no report"))
    } else {
        failed.into_iter().take(20).collect::<Vec<_>>().join("\u{1}")
    };
    Some(format!("{status}\t{passed}\t{}\t{}", all.len(), details.replace(['\r', '\n'], " ")))
}

fn drawing(first: &Page, url: &Url, source: &str, document: &Document) -> Option<&'static str> {
    let is_print = url.path().contains("-print.");
    let Some(mut actual) = draw(first, url, source.contains("-wait"), is_print)? else {
        return Some("timeout");
    };
    keep(&mut actual, &pages(document));
    let references = references(document);
    if references.is_empty() {
        return Some("pass");
    }
    let allowed = fuzziness(document);
    let mut matched = None;
    for (same, target) in references {
        let mut target = url.join(&target).ok()?;
        // A variant is one of the test and its references alike.
        if target.query().is_none() {
            target.set_query(url.query());
        }
        let waits = fetch(&target).is_some_and(|source| source.contains("-wait"));
        let Some(expected) = draw(first, &target, waits, is_print)? else { return Some("timeout") };
        // Two empty pages say nothing about whether a feature works.
        if same && actual.iter().chain(&expected).all(is_blank) {
            return Some("blank");
        }
        let equal = actual.len() == expected.len()
            && actual.iter().zip(&expected).all(|(a, b)| is_equal(a, b, allowed));
        if same {
            // One matching reference is enough.
            matched = Some(matched.unwrap_or(false) || equal);
        } else if equal {
            return Some("fail");
        }
    }
    Some(if matched.unwrap_or(true) { "pass" } else { "fail" })
}

fn fetch(url: &Url) -> Option<String> {
    let request = spook_net::Request::get(url.clone(), None);
    let response = spook_net::Client::default().fetch(&request).ok()?;
    let encoding = spook_html::encoding(&response.body, response.charset().as_deref());
    Some(spook_encoding::decode(&response.body, encoding.unwrap_or_default()))
}

/// Draws a page, or returns `Some(None)` if it says that it is not ready and
/// stays that way.
fn draw(first: &Page, url: &Url, waits: bool, is_print: bool) -> Option<Option<Vec<Drawn>>> {
    /// <https://web-platform-tests.org/writing-tests/reftests.html#controlling-when-comparison-occurs>
    const IS_WAITING: &str =
        "/(^|\\s)(reftest|test)-wait(\\s|$)/.test(document.documentElement?.getAttribute('class'))";
    let mut page = fresh(first);
    page.navigate(url.clone());
    page.wait();
    if waits {
        let _ = page
            .evaluate("document.documentElement?.dispatchEvent(new Event('TestRendered', {bubbles: true}))");
        let mut is_ready = false;
        page.run_until(NORMAL, &mut |page| {
            is_ready = page.evaluate(IS_WAITING).as_deref() == Ok("false");
            is_ready || page.is_at_rest()
        });
        if !is_ready {
            return Some(None);
        }
    }
    if is_print {
        let mut rasterizer = page.rasterizer();
        let sheets = page.print(PAPER).into_iter().map(|Sheet { size, list }| {
            let size = size.map(|side| (side.round() as u32).clamp(1, 8000));
            let mut pixels = vec![0; (size[0] * size[1] * 4) as usize];
            let scene = Scene::new(list, spook_css::Color::WHITE, [0.0; 2]);
            rasterizer.draw(&scene, &mut pixels, size[0], size[1], 1.0).then_some(Drawn { size, pixels })
        });
        return sheets.collect::<Option<Vec<_>>>().map(Some);
    }
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    let is_drawn = page.render(&mut pixels, WIDTH, HEIGHT, 1.0);
    is_drawn.then(|| Some(vec![Drawn { size: [WIDTH, HEIGHT], pixels }]))
}

/// The ranges of pages to compare with a reference, from 1, if a test does not
/// want all:
/// <https://web-platform-tests.org/writing-tests/print-reftests.html>
fn pages(document: &Document) -> Vec<[usize; 2]> {
    let meta = elements(document, "meta").find(|meta| meta.attr("name") == Some("reftest-pages"));
    let ranges = meta.and_then(|meta| meta.attr("content")).unwrap_or_default();
    let range = |range: &str| {
        let number = |text: &str, other| if text.is_empty() { Some(other) } else { text.parse().ok() };
        let (first, last) = range.trim().split_once('-').unwrap_or((range.trim(), range.trim()));
        Some([number(first.trim(), 1)?, number(last.trim(), usize::MAX)?])
    };
    ranges.split(',').filter(|part| !part.trim().is_empty()).filter_map(range).collect()
}

fn keep(drawn: &mut Vec<Drawn>, pages: &[[usize; 2]]) {
    let mut page = 0;
    drawn.retain(|_| {
        page += 1;
        pages.is_empty() || pages.iter().any(|[first, last]| (*first..=*last).contains(&page))
    });
}

/// A window or a printed page.
struct Drawn {
    size: [u32; 2],
    pixels: Vec<u8>,
}

fn is_blank(drawn: &Drawn) -> bool {
    drawn.pixels.iter().all(|byte| *byte == 255)
}

fn is_equal(a: &Drawn, b: &Drawn, (max_difference, max_pixels): (u8, usize)) -> bool {
    if a.size != b.size {
        return false;
    }
    let mut different = 0;
    for (a, b) in a.pixels.as_chunks::<4>().0.iter().zip(b.pixels.as_chunks::<4>().0) {
        let difference = a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap_or(0);
        if difference > max_difference {
            return false;
        }
        different += usize::from(difference > 0);
    }
    different <= max_pixels
}

pub fn elements<'a>(document: &'a Document, name: &'a str) -> impl Iterator<Item = &'a Element> {
    document.descendants(document.root()).filter_map(|n| document.element(n)).filter(move |e| e.name == name)
}

/// Reads a file of a test. In XML, links to references can have a prefix.
pub fn parse(path: &str, text: &str) -> Document {
    let is_xml = [".svg", ".xht", ".xhtml"].iter().any(|end| path.ends_with(end));
    let document = is_xml.then(|| spook_html::parse_xml(text));
    document.filter(|document| !references(document).is_empty()).unwrap_or_else(|| spook_html::parse(text))
}

/// Each reference, and whether it should look the same or different.
pub fn references(document: &Document) -> Vec<(bool, String)> {
    elements(document, "link")
        .filter_map(|link| {
            let same = match link.attr("rel")?.trim() {
                "match" => true,
                "mismatch" => false,
                _ => return None,
            };
            Some((same, link.attr("href")?.to_owned()))
        })
        .collect()
}

/// The most that pixels may differ, and how many may differ at all:
/// `[reference:][maxDifference=]0-2;[totalPixels=]0-100`.
fn fuzziness(document: &Document) -> (u8, usize) {
    let parse = |content: &str| {
        let (difference, pixels) = content.rsplit(':').next()?.split_once(';')?;
        let most = |range: &str| range.rsplit(['-', '=']).next()?.trim().parse::<usize>().ok();
        Some((most(difference)?.min(255) as u8, most(pixels)?))
    };
    elements(document, "meta")
        .filter(|meta| meta.attr("name") == Some("fuzzy"))
        .find_map(|meta| parse(meta.attr("content")?))
        .unwrap_or((0, 0))
}
