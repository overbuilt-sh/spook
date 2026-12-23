//! `cargo run --release -p spook-engine --example wpt -- <wpt checkout> <output dir> [path prefix]...`
//!
//! Runs Web Platform Tests. Script tests pass if all of their subtests do;
//! reference tests if a page and its reference draw the same pixels; crash
//! tests if the page loads. Tests with ".https." in their name go over HTTPS.
//! Workers are separate processes, so that a crash or a hang costs one test.

mod list;
mod page;
mod server;

use server::Address;
use spook_engine::Url;
use std::collections::BTreeMap;
use std::error::Error;
use std::fmt::Write as _;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Tests that take longer than this hang.
const TIMEOUT: Duration = Duration::from_secs(80);

/// What came of a test.
#[derive(Default)]
struct Outcome {
    status: String,
    /// Subtests that passed, and all of them.
    passed: usize,
    subtests: usize,
    /// The first subtests that failed.
    details: String,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, http, https, certificate] if flag == "--worker" => {
            let certificate: Result<_, _> = certificate.split(',').map(str::parse).collect();
            let (http, https) = (Url::parse(http)?, Url::parse(https)?);
            page::work(&Address { http, https, certificate: certificate? })
        }
        [root, output, prefixes @ ..] => run(Path::new(root), Path::new(output), prefixes),
        _ => Err("usage: wpt <wpt checkout> <output dir> [path prefix]...".into()),
    }
}

fn run(root: &Path, output: &Path, prefixes: &[String]) -> Result<(), Box<dyn Error>> {
    let root = root.canonicalize()?;
    let mut queue = list::find_tests(&root)?;
    queue.retain(|path| prefixes.is_empty() || prefixes.iter().any(|p| path.starts_with(p.as_str())));
    eprintln!("{} tests", queue.len());

    let origin = server::serve(root)?;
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
    let results: BTreeMap<String, Outcome> = finished.iter().collect();

    std::fs::create_dir_all(output)?;
    let (mut lines, mut passing, mut details) = (String::new(), String::new(), String::new());
    for (path, outcome) in &results {
        let Outcome { status, passed, subtests, .. } = outcome;
        let _ = match subtests {
            0 => writeln!(lines, "{status} {path}"),
            _ => writeln!(lines, "{status} {path} {passed}/{subtests}"),
        };
        if status == "pass" {
            let _ = writeln!(passing, "{path}");
        }
        for line in outcome.details.split('\u{1}').filter(|line| !line.is_empty()) {
            let _ = writeln!(details, "{path}\t{line}");
        }
    }
    std::fs::write(output.join("results.txt"), lines)?;
    std::fs::write(output.join("passing.txt"), passing)?;
    std::fs::write(output.join("details.txt"), details)?;
    let summary = summarize(&results);
    std::fs::write(output.join("summary.md"), &summary)?;
    println!("{summary}");
    Ok(())
}

fn summarize(results: &BTreeMap<String, Outcome>) -> String {
    const STATUSES: [&str; 6] = ["pass", "fail", "blank", "crash", "timeout", "error"];
    const COLUMNS: usize = STATUSES.len();
    // The last two are for subtests.
    let mut rows: BTreeMap<String, [usize; COLUMNS + 2]> = BTreeMap::new();
    let mut total = [0; COLUMNS + 2];
    for (path, outcome) in results {
        let mut parts = path.split('/');
        let first = parts.next().unwrap_or("");
        // CSS is a third of everything, so it is worth splitting up.
        let area =
            if first == "css" { format!("css/{}", parts.next().unwrap_or("")) } else { first.to_owned() };
        let column = STATUSES.iter().position(|s| *s == outcome.status).unwrap_or(COLUMNS - 1);
        for row in [rows.entry(area).or_default(), &mut total] {
            row[column] += 1;
            row[COLUMNS] += outcome.passed;
            row[COLUMNS + 1] += outcome.subtests;
        }
    }
    let mut text = format!("| Area | Passing | {} | subtests |\n", STATUSES.join(" | "));
    let _ = writeln!(text, "{}|", "|---".repeat(COLUMNS + 3));
    let mut row = |name: &str, counts: &[usize; COLUMNS + 2]| {
        let (tests, subtests) = counts.split_at(COLUMNS);
        let share = tests[0] as f64 * 100.0 / tests.iter().sum::<usize>().max(1) as f64;
        let cells = tests.iter().map(usize::to_string).collect::<Vec<_>>().join(" | ");
        let _ = writeln!(text, "| {name} | {share:.1}% | {cells} | {} of {} |", subtests[0], subtests[1]);
    };
    row("**All**", &total);
    rows.iter().for_each(|(name, counts)| row(name, counts));
    text
}

struct Worker {
    process: Child,
    input: ChildStdin,
    output: Receiver<String>,
}

impl Worker {
    fn start(origin: &Address) -> Option<Self> {
        let certificate: Vec<String> = origin.certificate.iter().map(u8::to_string).collect();
        let mut process = Command::new(std::env::current_exe().ok()?)
            .args(["--worker", origin.http.as_str(), origin.https.as_str(), &certificate.join(",")])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Shows why a worker crashed.
            .stderr(Stdio::inherit())
            .spawn()
            .ok()?;
        let input = process.stdin.take()?;
        let lines = BufReader::new(process.stdout.take()?).lines();
        let (sender, output) = channel();
        std::thread::spawn(move || lines.map_while(Result::ok).try_for_each(|line| sender.send(line)));
        Some(Self { process, input, output })
    }

    /// Runs one test, starting a worker if there is none or the last one died.
    fn run(worker: &mut Option<Self>, origin: &Address, path: &str) -> Outcome {
        if worker.is_none() {
            *worker = Self::start(origin);
        }
        let outcome = |status: &str| Outcome { status: status.to_owned(), ..Outcome::default() };
        let Some(running) = worker else { return outcome("error") };
        let sent = writeln!(running.input, "{path}");
        let status = match running.output.recv_timeout(TIMEOUT) {
            Ok(line) if sent.is_ok() => {
                let mut parts = line.splitn(4, '\t');
                let mut next = || parts.next().unwrap_or("");
                let status = next().to_owned();
                let mut number = || next().parse().unwrap_or(0);
                let (passed, subtests) = (number(), number());
                return Outcome { status, passed, subtests, details: next().to_owned() };
            }
            Err(RecvTimeoutError::Timeout) => "timeout",
            _ => "crash",
        };
        let _ = running.process.kill();
        let _ = running.process.wait();
        *worker = None;
        outcome(status)
    }
}
