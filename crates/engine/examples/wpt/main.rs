//! `cargo run --release -p spook-engine --example wpt -- <wpt checkout> <output dir> [path prefix]...`
//!
//! Runs Web Platform Tests. Script tests pass if all of their subtests do;
//! reference tests if a page and its reference draw the same pixels; crash
//! tests if the page loads. `--shard 2/4` as a prefix runs the second of four
//! equal parts, and `--minutes 90` stops a run that takes longer. Tests with ".https." in their name or
//! `wpt_flags=https` in their query go over HTTPS.
//! With `SPOOK_APART` set, pages have the network and stored data as if they were in
//! a process of their own.
//! Workers are separate processes, so that a crash or a hang costs one test.

mod devices;
mod http2;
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
use std::time::{Duration, Instant};

/// Tests that take longer than this hang.
const TIMEOUT: Duration = Duration::from_secs(80);
/// How often a run says how far it is.
const PROGRESS: Duration = Duration::from_secs(60);

/// What came of a test.
#[derive(Default)]
struct Outcome {
    status: String,
    /// Subtests that passed, and all of them.
    passed: usize,
    subtests: usize,
    /// The first subtests that failed.
    details: String,
    seconds: f32,
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag, root] if flag == "--list" => {
            let mut paths = list::find_tests(&Path::new(root).canonicalize()?)?;
            paths.sort();
            for path in paths {
                println!("{path}");
            }
            Ok(())
        }
        [flag, http, https, http2, certificate] if flag == "--worker" => {
            let certificate: Result<_, _> = certificate.split(',').map(str::parse).collect();
            let [http, https, http2] = [http, https, http2].map(|url| Url::parse(url));
            page::work(&Address { http: http?, https: https?, http2: http2?, certificate: certificate? })
        }
        [root, output, rest @ ..] => run(Path::new(root), Path::new(output), &Selection::parse(rest)?),
        _ => {
            Err("usage: wpt <wpt checkout> <output dir> [--shard n/count] [--minutes n] [path prefix]..."
                .into())
        }
    }
}

/// Which tests to run, and for how long.
struct Selection {
    prefixes: Vec<String>,
    /// The part of all tests, from 0, and how many parts there are.
    shard: (usize, usize),
    limit: Duration,
}

impl Selection {
    fn parse(arguments: &[String]) -> Result<Self, Box<dyn Error>> {
        let mut selection =
            Self { prefixes: Vec::new(), shard: (0, 1), limit: Duration::from_secs(180 * 60) };
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            let mut value = || arguments.next().ok_or(format!("{argument} needs a value"));
            match argument.as_str() {
                "--shard" => {
                    let (part, count) = value()?.split_once('/').ok_or("a shard is like 1/4")?;
                    selection.shard =
                        (part.parse::<usize>()?.saturating_sub(1), count.parse::<usize>()?.max(1));
                }
                "--minutes" => selection.limit = Duration::from_secs(60 * value()?.parse::<u64>()?),
                prefix => selection.prefixes.push(prefix.to_owned()),
            }
        }
        Ok(selection)
    }
}

fn run(root: &Path, output: &Path, selection: &Selection) -> Result<(), Box<dyn Error>> {
    let root = root.canonicalize()?;
    let mut queue = list::find_tests(&root)?;
    let prefixes = &selection.prefixes;
    queue.retain(|path| prefixes.is_empty() || prefixes.iter().any(|p| path.starts_with(p.as_str())));
    queue.sort();
    let (part, count) = selection.shard;
    let queue: Vec<String> = queue.into_iter().skip(part).step_by(count).collect();
    let total = queue.len();
    eprintln!("{total} tests");

    let origin = server::serve(root)?;
    let queue = Arc::new(Mutex::new(queue));
    let (sender, finished) = channel();
    let count = std::thread::available_parallelism()?.get();
    let running = Arc::new(Mutex::new(vec![None; count]));
    for place in 0..count {
        let (queue, sender, origin) = (queue.clone(), sender.clone(), origin.clone());
        let running = running.clone();
        std::thread::spawn(move || {
            let mut worker = None;
            loop {
                let Some(path) = queue.lock().ok().and_then(|mut q| q.pop()) else { return };
                let started = Instant::now();
                let show = |test| _ = running.lock().map(|mut running| running[place] = test);
                show(Some((path.clone(), started)));
                let mut outcome = Worker::run(&mut worker, &origin, &path);
                outcome.seconds = started.elapsed().as_secs_f32();
                show(None);
                if sender.send((path, outcome)).is_err() {
                    return;
                }
            }
        });
    }
    drop(sender);
    let mut results: BTreeMap<String, Outcome> = BTreeMap::new();
    let (started, mut told) = (Instant::now(), Instant::now());
    loop {
        match finished.recv_timeout(PROGRESS) {
            Ok((path, outcome)) => _ = results.insert(path, outcome),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if told.elapsed() >= PROGRESS {
            told = Instant::now();
            let oldest = running.lock().ok().and_then(|r| r.iter().flatten().min_by_key(|t| t.1).cloned());
            let oldest = oldest.map(|(path, since)| format!(", {}s in {path}", since.elapsed().as_secs()));
            let minutes = started.elapsed().as_secs() / 60;
            eprintln!("{minutes} min: {} of {total}{}", results.len(), oldest.unwrap_or_default());
        }
        // What is running still ends by itself.
        if started.elapsed() >= selection.limit
            && let Ok(mut queue) = queue.lock()
        {
            queue.clear();
        }
    }

    let mut times: Vec<_> = results.iter().map(|(path, outcome)| (outcome.seconds, path)).collect();
    times.sort_by(|a, b| b.0.total_cmp(&a.0));
    let times: String = times
        .iter()
        .map(|(seconds, path)| format!("{seconds:.1} {} {path}\n", results[*path].status))
        .collect();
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
    std::fs::write(output.join("times.txt"), times)?;
    let summary = summarize(&results);
    std::fs::write(output.join("summary.md"), &summary)?;
    println!("{summary}");
    match total - results.len() {
        0 => Ok(()),
        missing => Err(format!("{missing} tests did not run in time").into()),
    }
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
            .arg("--worker")
            .args([&origin.http, &origin.https, &origin.http2].map(Url::as_str))
            .arg(certificate.join(","))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            // Shows why a worker crashed.
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|error| eprintln!("no worker: {error}"))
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
                return Outcome { status, passed, subtests, details: next().to_owned(), seconds: 0.0 };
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
