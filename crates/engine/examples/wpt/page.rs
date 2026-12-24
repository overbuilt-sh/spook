//! Runs single tests, in a process that may crash.

use crate::server::{self, Address};
use spook_dom::{Document, Element};
use spook_engine::{Cookie, Key, Modifiers, Page, Url, trust_only};
use std::error::Error;
use std::time::{Duration, Instant, SystemTime};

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

fn test(first: &Page, origin: &Address, path: &str) -> Option<String> {
    let is_secure =
        [".https.", ".h2.", ".any.serviceworker", "wpt_flags=https"].iter().any(|part| path.contains(part));
    let url = if is_secure { &origin.https } else { &origin.http }.join(path).ok()?;
    let source = fetch(&url)?;
    let document = spook_html::parse(&source);
    if source.contains("testharness.js") {
        return harness(first, url, &document);
    }
    drawing(first, &url, &source, &document).map(|status| format!("{status}\t0\t0"))
}

/// Does the next thing that a test wants of the user, if there is any. See
/// `driver.js`.
fn drive(page: &mut Page) -> bool {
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
        "report" => page.report_test(&fields.join("\t")),
        "deleteCookies" => page.remove_cookies(),
        "keyDown" | "keyUp" => {
            let (key, code) = (text(0).to_owned(), text(1).to_owned());
            let key = Key { key, code, modifiers, ..Key::default() };
            if kind == "keyUp" { page.key_released(&key) } else { _ = page.key_pressed(&key) }
        }
        "pointerMove" => page.mouse_moved(x, y, modifiers),
        "pointerDown" => page.mouse_pressed(x, y, number(2) as u8, modifiers),
        "pointerUp" => _ = page.mouse_released(x, y, number(2) as u8, modifiers),
        "scroll" => _ = page.wheel_turned(x, y, [number(2), number(3)], modifiers),
        other => unreachable!("the step {other}"),
    }
    true
}

/// A cookie as <https://w3c.github.io/webdriver/#cookies> wants it, in a script.
fn describe(cookie: &Cookie) -> String {
    let text = |text: &str| {
        let units: Vec<String> = text.encode_utf16().map(|unit| format!("\\u{unit:04x}")).collect();
        format!("\"{}\"", units.concat())
    };
    let since = |time: SystemTime| time.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    let expiry = cookie.expires.map(|time| format!(", expiry: {}", since(time))).unwrap_or_default();
    format!(
        "{{name: {}, value: {}, path: {}, domain: {}, secure: {}, httpOnly: {}, sameSite: '{:?}'{expiry}}}",
        text(&cookie.name),
        text(&cookie.value),
        text(&cookie.path),
        text(&cookie.domain),
        cookie.secure,
        cookie.http_only,
        cookie.same_site,
    )
}

fn harness(first: &Page, url: Url, document: &Document) -> Option<String> {
    let is_long = elements(document, "meta")
        .any(|meta| meta.attr("name") == Some("timeout") && meta.attr("content") == Some("long"));
    let mut page = first.private_sibling();
    page.set_opens_windows(true);
    page.navigate(url);
    let end = Instant::now() + if is_long { LONG } else { NORMAL };
    let mut report = String::new();
    page.run_until(if is_long { LONG } else { NORMAL }, &mut |page| {
        if page.is_loading() {
            return false;
        }
        while Instant::now() < end && drive(page) {}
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
    let Some(actual) = draw(first, url, source.contains("-wait"))? else { return Some("timeout") };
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
        let Some(expected) = draw(first, &target, waits)? else { return Some("timeout") };
        // Two empty pages say nothing about whether a feature works.
        if same && is_blank(&actual) && is_blank(&expected) {
            return Some("blank");
        }
        let equal = is_equal(&actual, &expected, allowed);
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
fn draw(first: &Page, url: &Url, waits: bool) -> Option<Option<Vec<u8>>> {
    /// <https://web-platform-tests.org/writing-tests/reftests.html#controlling-when-comparison-occurs>
    const IS_WAITING: &str =
        "/(^|\\s)(reftest|test)-wait(\\s|$)/.test(document.documentElement?.getAttribute('class'))";
    let mut page = first.private_sibling();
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
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    page.render(&mut pixels, WIDTH, HEIGHT, 1.0).then_some(Some(pixels))
}

fn is_blank(pixels: &[u8]) -> bool {
    pixels.iter().all(|byte| *byte == 255)
}

fn is_equal(a: &[u8], b: &[u8], (max_difference, max_pixels): (u8, usize)) -> bool {
    let mut different = 0;
    for (a, b) in a.as_chunks::<4>().0.iter().zip(b.as_chunks::<4>().0) {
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
