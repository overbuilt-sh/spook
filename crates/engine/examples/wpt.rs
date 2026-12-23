//! `cargo run --release -p spook-engine --example wpt -- <wpt checkout> <output dir> [path prefix]...`
//!
//! Runs Web Platform Tests. Reference tests pass if a page and its reference
//! draw the same pixels; crash tests pass if the page loads. Tests that need
//! JavaScript count as not passing. Workers are separate processes, so that a
//! crash or a hang costs one test.

use spook_dom::{Document, Element};
use spook_engine::{Page, Url};
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const WIDTH: u32 = 800;
const HEIGHT: u32 = 600;
const TIMEOUT: Duration = Duration::from_secs(20);

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, origin] if flag == "--worker" => work(&Url::parse(origin)?),
        [root, output, prefixes @ ..] => run(Path::new(root), Path::new(output), prefixes),
        _ => Err("usage: wpt <wpt checkout> <output dir> [path prefix]...".into()),
    }
}

// The main process.

fn run(root: &Path, output: &Path, prefixes: &[String]) -> Result<(), Box<dyn Error>> {
    let root = root.canonicalize()?;
    let mut results = BTreeMap::new();
    let mut queue = Vec::new();
    let mut files = Vec::new();
    find_files(&root, &root, &mut files)?;
    for path in files {
        if !prefixes.is_empty() && !prefixes.iter().any(|p| path.starts_with(p.as_str())) {
            continue;
        }
        match classify(&root, &path) {
            Some(Kind::Script) => _ = results.insert(path, "script".to_owned()),
            Some(Kind::Runnable) => queue.push(path),
            None => {}
        }
    }
    eprintln!("{} tests to run, {} that need scripts", queue.len(), results.len());

    let origin = serve(root)?;
    let queue = Arc::new(Mutex::new(queue));
    let (sender, finished) = channel();
    for _ in 0..std::thread::available_parallelism()?.get() {
        let (queue, sender, origin) = (queue.clone(), sender.clone(), origin.clone());
        std::thread::spawn(move || {
            let mut worker = None;
            loop {
                let Some(path) = queue.lock().ok().and_then(|mut q| q.pop()) else { return };
                let status = Worker::run(&mut worker, &origin, &path);
                if sender.send((path, status)).is_err() {
                    return;
                }
            }
        });
    }
    drop(sender);
    results.extend(finished);

    std::fs::create_dir_all(output)?;
    let lines = |keep: &dyn Fn(&str) -> bool, status: bool| {
        results.iter().filter(|(_, s)| keep(s)).fold(String::new(), |mut text, (path, s)| {
            let _ = if status { writeln!(text, "{s} {path}") } else { writeln!(text, "{path}") };
            text
        })
    };
    std::fs::write(output.join("results.txt"), lines(&|_| true, true))?;
    std::fs::write(output.join("passing.txt"), lines(&|s| s == "pass", false))?;
    let summary = summarize(&results);
    std::fs::write(output.join("summary.md"), &summary)?;
    println!("{summary}");
    Ok(())
}

fn summarize(results: &BTreeMap<String, String>) -> String {
    const STATUSES: [&str; 7] = ["pass", "fail", "blank", "script", "crash", "timeout", "error"];
    let mut rows: BTreeMap<String, [usize; 7]> = BTreeMap::new();
    let mut total = [0; 7];
    for (path, status) in results {
        let mut parts = path.split('/');
        let first = parts.next().unwrap_or("");
        // CSS is a third of everything, so it is worth splitting up.
        let area =
            if first == "css" { format!("css/{}", parts.next().unwrap_or("")) } else { first.to_owned() };
        let column = STATUSES.iter().position(|s| s == status).unwrap_or(6);
        rows.entry(area).or_default()[column] += 1;
        total[column] += 1;
    }
    let mut text = format!("| Area | Passing | {} |\n|---|---|{}\n", STATUSES.join(" | "), "---|".repeat(7));
    let mut row = |name: &str, counts: &[usize; 7]| {
        let all = counts.iter().sum::<usize>().max(1);
        let cells = counts.map(|n| n.to_string()).join(" | ");
        let _ = writeln!(text, "| {name} | {:.1}% | {cells} |", counts[0] as f64 * 100.0 / all as f64);
    };
    row("**All**", &total);
    rows.iter().for_each(|(name, counts)| row(name, counts));
    text
}

fn find_files(root: &Path, directory: &Path, out: &mut Vec<String>) -> std::io::Result<()> {
    // Not tests, or tests of the test tools.
    const SKIPPED: [&str; 8] = [
        "support",
        "resources",
        "tools",
        "common",
        "infrastructure",
        "reference",
        "docs",
        "conformance-checkers",
    ];
    for entry in std::fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let kind = entry.file_type()?;
        if kind.is_dir() && !name.starts_with('.') && !SKIPPED.contains(&name.as_str()) {
            find_files(root, &entry.path(), out)?;
        } else if kind.is_file()
            && let Ok(path) = entry.path().strip_prefix(root)
        {
            out.push(path.to_string_lossy().into_owned());
        }
    }
    Ok(())
}

enum Kind {
    Runnable,
    Script,
}

fn classify(root: &Path, path: &str) -> Option<Kind> {
    if [".any.js", ".window.js", ".worker.js"].iter().any(|end| path.ends_with(end)) {
        return Some(Kind::Script);
    }
    let is_page = [".html", ".htm", ".xht", ".xhtml", ".svg"].iter().any(|end| path.ends_with(end));
    if !is_page || path.contains("-manual.") {
        return None;
    }
    let bytes = std::fs::read(root.join(path)).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let reference = text.contains("rel=") && !references(&spook_html::parse(&text)).is_empty();
    let crash = path.contains("/crashtests/") || path.contains("-crash.");
    if text.contains("testharness.js") || ((reference || crash) && text.contains("<script")) {
        Some(Kind::Script)
    } else {
        (reference || crash).then_some(Kind::Runnable)
    }
}

struct Worker {
    process: Child,
    input: ChildStdin,
    output: Receiver<String>,
}

impl Worker {
    fn start(origin: &Url) -> Option<Self> {
        let mut process = Command::new(std::env::current_exe().ok()?)
            .args(["--worker", origin.as_str()])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let input = process.stdin.take()?;
        let lines = BufReader::new(process.stdout.take()?).lines();
        let (sender, output) = channel();
        std::thread::spawn(move || lines.map_while(Result::ok).try_for_each(|line| sender.send(line)));
        Some(Self { process, input, output })
    }

    /// Runs one test, starting a worker if there is none or the last one died.
    fn run(worker: &mut Option<Self>, origin: &Url, path: &str) -> String {
        if worker.is_none() {
            *worker = Self::start(origin);
        }
        let Some(running) = worker else { return "error".to_owned() };
        let sent = writeln!(running.input, "{path}");
        let status = match running.output.recv_timeout(TIMEOUT) {
            Ok(status) if sent.is_ok() => return status,
            Err(RecvTimeoutError::Timeout) => "timeout",
            _ => "crash",
        };
        let _ = running.process.kill();
        let _ = running.process.wait();
        *worker = None;
        status.to_owned()
    }
}

/// Serves the checkout on this machine only.
fn serve(root: PathBuf) -> Result<Url, Box<dyn Error>> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    let origin = Url::parse(&format!("http://{}/", listener.local_addr()?))?;
    let base = origin.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let (root, base) = (root.clone(), base.clone());
            std::thread::spawn(move || respond(&stream, &root, &base));
        }
    });
    Ok(origin)
}

fn respond(stream: &TcpStream, root: &Path, base: &Url) -> Option<()> {
    let mut lines = BufReader::new(stream).lines().map_while(Result::ok);
    let request = lines.next()?;
    lines.take_while(|line| !line.is_empty()).for_each(drop);
    // Joining also resolves any "..", so nothing outside the checkout is served.
    let url = base.join(request.split(' ').nth(1)?).ok()?;
    let relative = Url::parse(&format!("file://{}", url.path())).ok()?.to_file_path().ok()?;
    let path = root.join(relative.strip_prefix("/").ok()?);
    let kind = match path.extension().and_then(|e| e.to_str()).unwrap_or("") {
        "html" | "htm" => "text/html",
        "xht" | "xhtml" => "application/xhtml+xml",
        "css" => "text/css",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        _ => "application/octet-stream",
    };
    let mut out = stream;
    let (status, body) = match std::fs::read(path) {
        Ok(body) => ("200 OK", body),
        Err(_) => ("404 Not Found", Vec::new()),
    };
    let length = body.len();
    write!(
        out,
        "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
    )
    .ok()?;
    out.write_all(&body).ok()
}

// Workers.

fn work(origin: &Url) -> Result<(), Box<dyn Error>> {
    let first = Page::new(WIDTH as f32, HEIGHT as f32);
    for path in std::io::stdin().lines() {
        println!("{}", test(&first, origin, &path?).unwrap_or("error"));
    }
    Ok(())
}

fn test(first: &Page, origin: &Url, path: &str) -> Option<&'static str> {
    let url = origin.join(path).ok()?;
    let response = fetch(&url)?;
    let document = spook_html::parse(&response);
    let actual = draw(first, &url)?;
    let references = references(&document);
    if references.is_empty() {
        return Some("pass");
    }
    let allowed = fuzziness(&document);
    let mut matched = None;
    for (same, target) in references {
        let expected = draw(first, &url.join(&target).ok()?)?;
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
    let response = spook_net::fetch(&request, &spook_net::Cookies::default()).ok()?;
    Some(spook_html::decode(&response.body, response.charset().as_deref()))
}

fn draw(first: &Page, url: &Url) -> Option<Vec<u8>> {
    let mut page = first.sibling();
    page.navigate(url.clone());
    page.wait();
    let mut pixels = vec![0; (WIDTH * HEIGHT * 4) as usize];
    page.render(&mut pixels, WIDTH, HEIGHT, 1.0).then_some(pixels)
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

fn elements<'a>(document: &'a Document, name: &'a str) -> impl Iterator<Item = &'a Element> {
    document.descendants(document.root()).filter_map(|n| document.element(n)).filter(move |e| e.name == name)
}

/// Each reference, and whether it should look the same or different.
fn references(document: &Document) -> Vec<(bool, String)> {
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
